/**
 * Store 契约守卫：**界面里用到的 store 成员，必须在 store 里真的导出**。
 *
 * ## 为什么需要它
 * 真实事故（2026-09-12 用户实测）：给 `useAppStore` 新增了 `channels`/`refreshChannels`
 * 之后，长时间运行的 dev 会话里 Pinia 还是**旧实例**（当时没接 HMR），
 * 于是设置页里 `app.refreshChannels is not a function`、`channels.value.find` 抛错 ⇒
 * **一个分区渲染抛错，整个设置页再也 patch 不动**（用户看到的是"点设置卡死、
 * 过一会儿弹出好几个设置、主题延迟切换"）。
 *
 * 那一半靠 store 接 HMR 修掉了；这一半是**编译期/测试期就能拦住**的部分：
 * 只要 `.vue`/`.ts` 里出现 `app.xxx` / `chat.xxx`，而 store 的 `return { … }` 里没有 `xxx`，
 * 就直接报出来（并指到文件与行号），不必等运行时炸。
 *
 * 判据刻意收紧：只认 `app.` / `chat.` 两个已知 store 的引用（局部变量重名时可能误报，
 * 所以要求 store 的导出名集合里**同时**存在若干个"核心名字"才认定这个文件是 store；
 * 误报的逃生阀是文件级 `store-contract-ok` 注释）。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { stripJsLiterals } from "../../scripts/jsScan.ts";
import { readChatStoreSrc } from "../../scripts/chatStoreSrc.ts";

const ROOT = join(import.meta.dirname, "..");
const STORES = [
  {
    /** 页内引用前缀 */
    prefix: "app",
    file: join(ROOT, "stores", "useAppStore.ts"),
    /** 用这几个名字确认"这个文件确实是那个 store"，避免把任意 `.ts` 当成 store 解析 */
    sanity: ["device", "toast", "themeColor"],
  },
  {
    prefix: "chat",
    file: join(ROOT, "stores", "useChatStore.ts"),
    sanity: ["messages", "conversations", "send"],
  },
];

/**
 * 去掉注释与字符串字面量：i18n key 形如 `"chat.toast.xxx"`，不剥掉会被当成 store 引用（误报）。
 *
 * ⚠️ 这里**以前**是三段按引号配对的正则，被实测到两种错法（正则字面量里的引号把全文件的
 * "字符串内/外"状态整体错位 ⇒ 假红；模板串 `${app.percent}` 被整段抹掉 ⇒ 假绿）。
 * 现在走 `scripts/jsScan.ts` 那份词法扫描（下面四格自证就是它的判据）。
 */
function stripStrings(src: string): string {
  return stripJsLiterals(src);
}

/** Vue 应用实例（`createApp()` 的返回值）不是 store，这几个成员要放行。 */
const NOT_STORE_MEMBERS = new Set([
  "config",
  "use",
  "mount",
  "unmount",
  "provide",
  "component",
  "directive",
  "mixin",
  "version",
]);

/**
 * ★ 扫描器自己的非空转用例（2026-09-28 加，起因是实测到的假红）。
 *
 * 这条护栏的判据形状是「把字符串抠掉，再找 `app.xxx` / `chat.xxx`」，
 * 而第一版抠法是按引号配对的正则三段替换 —— 它**分不清正则字面量里的引号**：
 * 一句 `/^r#*"/.test(x)` 里那个引号会被当成"字符串开始"，把后面**真正的代码**与
 * 后面**真正的字符串**配对错，于是整份文件的"里/外"状态翻转 —— 表现就是
 * `src/api/events.test.ts` 里那些**故意写来喂扫描器的 Rust 夹具**（`'app.emit("x", &p)'`）
 * 被读成了真实 store 用法 ⇒ 护栏红，而红得没有道理。
 * 同一种错法反过来也会**假绿**：真正该被抓的 `app.xxx` 若正好落在被误配的那一段里，就被抠掉了。
 *
 * 所以这里钉四件事：① 正则字面量不许把后面的状态带偏；② 转义引号不许提前结束字符串；
 * ③ 模板串里的 `${…}` **是代码**，占位里的真实引用必须还能被看见（原来的整段抹掉会瞎）；
 * ④ 注释里的 `app.xxx` 不算用法（第一版连注释都不抠，任何解释性注释都能造出假红）。
 */
test("扫描器不被引号型正则带偏（同一份文件里前后两段都得判对）", () => {
  const src = [
    "const re = /^r#*\"/.test(x);", // 正则字面量里带引号：以前的配对此刻就翻车
    "const fixture = 'app.emit(\"real-line\", &p);';", // 字符串里的用法：必须被抠掉
    "app.toastError(e, t('msg.fail'));", // 真实用法：必须留下来
  ].join("\n");
  const kept = [...stripStrings(src).matchAll(/\bapp\.([A-Za-z_$][\w$]*)/g)].map((m) => m[1]);
  assert.deepEqual(kept, ["toastError"], `该留下的真实用法必须唯一，实测留下：${JSON.stringify(kept)}`);
});

test("扫描器不被转义引号骗，也不吃穿下一行", () => {
  const src = 'const s = "a\\"b";\nconst t = app.channels;\n';
  const kept = [...stripStrings(src).matchAll(/\bapp\.([A-Za-z_$][\w$]*)/g)].map((m) => m[1]);
  assert.deepEqual(kept, ["channels"], `转义引号不该把下一行的真实用法一起吞掉：${JSON.stringify(kept)}`);
});

test("模板串的 ${…} 是代码：占位里的真实 store 引用不许被抹掉", () => {
  const src = "notify(`进度 ${app.percent}%`);\n";
  const kept = [...stripStrings(src).matchAll(/\bapp\.([A-Za-z_$][\w$]*)/g)].map((m) => m[1]);
  assert.deepEqual(kept, ["percent"], `模板占位里的用法是真用法（旧抠法整段抹 ⇒ 假绿）：${JSON.stringify(kept)}`);
});

test("注释里的 app.xxx 不算界面用法", () => {
  const src = "// 这里解释 app.refreshChannels 为什么不存在\n/* app.alsoFake */\nconst ok = 1;\n";
  const kept = [...stripStrings(src).matchAll(/\bapp\.([A-Za-z_$][\w$]*)/g)].map((m) => m[1]);
  assert.deepEqual(kept, [], `注释里的名字不该造出假红：${JSON.stringify(kept)}`);
});

/// 扫描范围 = **会进产物的代码**：`.vue` 与 `.ts`，但**不含 `*.test.ts`**。
///
/// 为什么不扫测试文件（2026-09-28 现算撞出来的）：这条判据的成立前提是"界面里用了没导出的成员
/// ⇒ 那一页运行时炸"，而测试文件根本不进包。更要紧的是它天然造出误报 ——
/// `utils/windowEntries.test.ts` 里有个**局部变量**就叫 `chat`，`chat.slice(...)` 被读成了
/// "界面用了 store 里不存在的成员"。这种局部重名的误报，文件的 doc 注释里本来就承认
/// （逃生阀是整文件 `store-contract-ok` 注释），但对测试文件来说正确的处理不是加白名单，
/// 而是把它请出分母 —— 与 `scripts/semver.mjs` 的 `isAppCodePath` 同一条口径：
/// **测试文件不算应用码**，所以也不该算"界面用法"。
function walk(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else if ((entry.name.endsWith(".vue") || entry.name.endsWith(".ts")) && !entry.name.endsWith(".test.ts")) out.push(full);
  }
  return out;
}

/**
 * 从 store 源码里取 `return { … }` 的**顶层标识符**集合。
 *
 * 只做浅层扫描（到与 `return {` 配对的 `}` 为止），够用且不会误判——
 * store 的返回是扁平的 `name,` / `name: alias,` 列表。
 */
function storeExports(file: string, sanity: string[]): Set<string> {
  const src = readFileSync(file, "utf8");
  const at = src.lastIndexOf("return {");
  assert.ok(at > 0, `${file} 里找不到 return {`);
  let depth = 0;
  let end = at + "return {".length - 1;
  for (let i = end; i < src.length; i++) {
    if (src[i] === "{") depth += 1;
    else if (src[i] === "}") {
      depth -= 1;
      if (depth === 0) {
        end = i;
        break;
      }
    }
  }
  const body = src.slice(at, end);
  const names = new Set<string>();
  for (const m of body.matchAll(/(^|[\s{,])([A-Za-z_$][\w$]*)\s*(:|,)/g)) {
    names.add(m[2]);
  }
  for (const s of sanity) {
    assert.ok(names.has(s), `${file} 的 return 里没有 ${s} —— 解析逻辑可能需要更新`);
  }
  return names;
}

for (const store of STORES) {
  test(`${store.prefix}.* 用到的每个成员都在 store 里导出`, () => {
    const exported = storeExports(store.file, store.sanity);
    const bad: string[] = [];
    for (const f of walk(ROOT)) {
      if (f.startsWith(join(ROOT, "stores"))) continue; // store 内部互调不算
      const raw = readFileSync(f, "utf8");
      if (raw.includes("store-contract-ok")) continue;
      const src = stripStrings(raw);
      // 只查"像 store 引用"的用法：`app.foo` / `app.foo(` —— 排除 `app.foo = ` 这类局部改写
      const re = new RegExp(`\\b${store.prefix}\\.([A-Za-z_$][\\w$]*)`, "g");
      for (const m of src.matchAll(re)) {
        const name = m[1];
        if (exported.has(name) || NOT_STORE_MEMBERS.has(name)) continue;
        const line = src.slice(0, m.index ?? 0).split("\n").length;
        bad.push(`${f.replace(ROOT + "/", "")}:${line}  ${store.prefix}.${name}`);
      }
    }
    // 去重（同一名字在多个文件里出现时各自报一条，便于定位）
    assert.deepEqual(
      [...new Set(bad)],
      [],
      `以下 store 成员在界面里被使用、但 store 并没有导出 —— 运行时会 undefined/不是函数，` +
        `并会让所在页面渲染卡死：\\n${[...new Set(bad)].join("\\n")}`,
    );
  });
}

// ---------------- 会话级 UI 收尾与慢响应回填（审计阶段 4 · 4.1-3 / 4.1-4 / 4.1-7） ----------

/**
 * 这三处都是"少写一行不会报错、只会让用户看见**别的会话**的状态"的缺陷，
 * 编译器与 `vue-tsc` 都管不着 ⇒ 只能按源码结构钉。
 *
 * ⚠️ 判据一律取**代码形状**（`x.value = false`、`if (id !== chat.activeConv) return`），
 * 不取中文描述 —— 本文件读的是原始源码（含注释），拿文案当判据会变成"注释替代码通过"。
 */
test("切会话必须收尾会话级浮层；离开聊天视图必须退多选", () => {
  const cw = readFileSync(join(ROOT, "components", "ChatWindow.vue"), "utf8");
  const from = cw.indexOf("() => chat.activeConv");
  const to = cw.indexOf("() => app.mobileView");
  assert.ok(from >= 0, "找不到 activeConv 的 watcher");
  assert.ok(to > from, "找不到 mobileView 的 watcher —— 4.1-4 会回归（TabBar 被永久藏掉）");
  const convWatch = cw.slice(from, to);
  for (const flag of ["membersOpen", "filesOpen", "tasksOpen", "announceViewOpen"]) {
    assert.ok(
      convWatch.includes(`${flag}.value = false`),
      `切会话时没清 ${flag}：面板会带着上一个会话的内容继续显示`,
    );
  }
  // 图片预览从批次 x 起是**全局那一份实例**（#40），不再有个本地 `lightboxOpen`。
  // 收尾要求没变、只是换了形状：按**来源**收 —— 无条件 close() 会把
  // "从任务详情点开的图"跟着切会话一起弄没，不收则会留着上一个会话的相册。
  assert.match(
    convWatch,
    /preview\.closeIfFrom\(`conv:\$\{prev\}`\)/,
    "切会话时没按来源收掉上一个会话给出的图片预览",
  );
  assert.ok(
    cw.slice(to).includes("exitMultiSelect()"),
    "mobileView watcher 里没退多选：返回会话列表后 multiSelectActive 会永久挂着",
  );
});

test("跨 IPC 的回填必须核对「数据还是不是当前会话/群」", () => {
  const cw = readFileSync(join(ROOT, "components", "ChatWindow.vue"), "utf8");
  const start = cw.indexOf("async function refreshLinkState");
  assert.ok(start >= 0, "找不到 refreshLinkState —— 改名要同步这条守卫");
  const end = cw.indexOf("\n}", start);
  assert.ok(end > start, "refreshLinkState 的函数体边界没找到");
  assert.ok(
    cw.slice(start, end).includes("if (id !== chat.activeConv) return"),
    "refreshLinkState 缺过期守卫：上一个对端的链路会写进当前聊天头（4.1-3）",
  );

  // 4.1-7 的守卫换形状：手工 `gid !== props.groupId` 已交给 TanStack Query 的 per-group key。
  // 现在要钉两件事 —— ①缓存键必须带群 id；②queryFn 必须用构建 options 时捕获的那个 id
  // （回调里现读 props 会让"还没开始执行的请求"按新群取数、却写进旧群的 key）。
  const gfp = readFileSync(join(ROOT, "components", "GroupFilesPanel.vue"), "utf8");
  assert.ok(
    gfp.includes("const gid = props.groupId"),
    "GroupFilesPanel 没在构建查询时捕获 groupId（4.1-7 的旧响应守卫会失去锚点）",
  );
  assert.ok(
    gfp.includes('queryKey: groupFilesKey(gid ?? "")'),
    "GroupFilesPanel 的查询没按群分键：切群后 A 群的清单会进 B 群（4.1-7）",
  );
  assert.ok(
    gfp.includes("queryFn: () => api.listGroupFiles(gid as string)"),
    "queryFn 必须在捕获的 gid 上取数：现读 props 会把慢响应写错 key（4.1-7）",
  );
  assert.ok(
    !gfp.includes("files.value = list"),
    "不要保留手工回填清单的第二条路径：缓存写入口只应有 Query",
  );
});

// ---------------- 历史翻页的两道闸与未读位移（审计阶段 4 · 4.1-2 + 2026-09-23 评审回修） ----

/**
 * 这三条都是"删掉一行不会编译错、只会让用户翻不动历史或定位错"的形状，
 * 而本仓没有能驱动 store 异步竞态的运行时夹具（与 `loadSeqs` 同处境）⇒ 按代码结构钉。
 * 判据取代码形状，不取注释文案。
 */
test("翻页单飞必须「并入在飞那一次」，不许把后来者直接弹回", () => {
  const st = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  const fn = st.slice(st.indexOf("if (historyTops.has(convId)) return;"));
  const head = fn.slice(0, fn.indexOf("async function loadMorePage"));
  assert.ok(
    head.includes("if (running) return running;"),
    "locateMessage / locateMessageInConv 靠「await 后长度没变」判断『已翻到头』，" +
      "单飞闸若直接 return 就会把「别人正在翻」误报成「没有更早历史」",
  );
  assert.ok(
    head.includes("page.finally("),
    "在飞记录必须自己摘除（finally），否则一次 IPC 抛错就把该会话的翻页永久锁死",
  );
});

test("「已翻到顶」结论必须在每次重新加载时作废，且作废点在任何 await 之前", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const fn = st.slice(st.indexOf("async function loadMessages("));
  const body = fn.slice(0, fn.indexOf("\n  }"));
  const del = body.indexOf("historyTops.delete(convId)");
  assert.ok(del >= 0, "loadMessages 不作废 historyTops ⇒ IPC 失败/seq 被抢的早退路径会永久挡死翻页");
  // ⚠️ 判据钉在**第一个 await**上，不钉在某条具体调用名上：以前写的是
  // `del < body.indexOf("await api.getMessageCount")`，把冷加载换成一条新命令之后
  // 那个字面量就消失了，这条红线会**永远绿灯** —— 而它守的是"早退路径漏清 historyTops"。
  const firstAwait = body.indexOf("await");
  assert.ok(firstAwait > 0, "loadMessages 里没有 await：判据前提塌了，改名要同步这条守卫");
  assert.ok(
    del < firstAwait,
    "作废点必须排在任何 await 之前：放在成功路径末尾时，catch 与过期早退都到不了那里",
  );
});

test("peers 只许经 mergePeerList 写入：每拍换掉整表引用 = 每 333ms 重画一屏", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const sites = [...st.matchAll(/peers\.value\s*=\s*([A-Za-z_$][\w$]*)/g)];
  assert.equal(
    sites.length,
    3,
    `peers 的写入点应为 3 处（refreshPeers / searchNearbyPeers / onPeers），实际 ${sites.length} 处：` +
      "多了就是有人又开始整表直写",
  );
  const bad = sites.filter((m) => m[1] !== "merged");
  assert.deepEqual(
    bad.map((m) => m[0]),
    [],
    "peers 必须写 mergePeerList 的结果：内容没变就不赋值，变了也只换真变的那台。" +
      "直接 `peers.value = <整个列表>` 会让所有读过 peers 的渲染（消息行模板里的 nicknameOf 就是）" +
      "每 333ms 全部失效一次",
  );
  assert.ok(st.includes('from "@/utils/peerMerge"'), "必须真的用那份合并函数，而不是就地再拼一遍");
});

test("isMobile 必须在 init 的第一个 await 之前定好，并同步写 html.is-mobile", () => {
  const st = stripComments(readFileSync(join(ROOT, "stores", "useAppStore.ts"), "utf8"));
  const at = st.indexOf("async function init()");
  assert.ok(at > 0, "找不到 app.init() —— 改名要同步这条守卫");
  const body = st.slice(at, st.indexOf("\n  }", at));
  const call = body.indexOf("applyIsMobile();");
  const firstAwait = body.indexOf("await ");
  assert.ok(call > 0, "init() 里没有 applyIsMobile()：判据前提变了");
  assert.ok(firstAwait > 0, "init() 里没有 await：判据前提变了");
  // 为什么钉"排在第一个 await 之前"：isMobile 只依赖 UA 与 matchMedia，**根本不需要等 IPC**。
  // 真机现场（#27）：`getSettings()` 之前那几步任一 reject，`App.vue` 的 `finally` 与
  // `boot.ts` 的 5s 硬定时器照样把骨架撤掉 ⇒ 手机上露出来的是 isMobile 仍是默认 false
  // 的那一帧起就一直挂着的**桌面三栏**。顺序错了不是"晚一点好"，是"永久错"。
  assert.ok(
    call < firstAwait,
    "applyIsMobile() 必须排在任何 await 之前：排在 IPC 之后，init 半途抛错就永远停在桌面布局",
  );
  assert.ok(
    body.includes('classList.toggle("is-mobile"'),
    "必须把同一个结论写进 html.is-mobile —— CSS 侧的布局级断点要用它挡掉" +
      "「WebView 首帧读到兜底视口宽度」那一档，否则 JS 说移动、CSS 说桌面",
  );
});

test("冷加载必须一次 IPC 取到最新一页，不许退回「先问总数再按 offset 取」两轮串行", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const at = st.indexOf("async function loadMessages(");
  assert.ok(at >= 0, "找不到 loadMessages —— 改名要同步这条守卫");
  const body = st.slice(at, st.indexOf("\n  }", at));
  const calls = [...body.matchAll(/\bapi\.(getMessageCount|getMessages|getLatestMessages)\b/g)];
  // 为什么钉"次数"而不是钉"没出现 getMessageCount"：切会话的冷加载正中间夹一次
  // `COUNT(*)` 查询，两轮都要排队过后端那把全局 `Mutex<Connection>` —— 多的一轮不是
  // 快一点慢一点的问题，而是用户切到一个冷会话时**先看到骨架、后看到内容**的那半拍。
  // 一个 await 的往返次数是本刀唯一可回归的东西，所以按调用点计数。
  assert.equal(
    calls.length,
    1,
    `冷加载发了 ${calls.length} 次消息页 IPC（${calls.map((c) => c[1]).join(" → ")}）：` +
      "必须一次拿完，count 那一轮是给翻页用的，不参与冷加载",
  );
  assert.equal(
    calls[0]?.[1],
    "getLatestMessages",
    "冷加载必须走「取尾部一页」那一条命令；退回 getMessages 需要 total 才能算 offset，等于把两轮串行带回来",
  );
});

test("prepend 后的未读位移必须按「真正新插入且会渲染」的行数算", () => {
  const st = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  const fn = st.slice(st.indexOf("async function loadMorePage("));
  const body = fn.slice(0, fn.indexOf("\n  }\n"));
  assert.ok(
    body.includes("!known.has(m.msg_id) && isRenderedInTimeline(m.kind)"),
    "mergeMessages 会按 msg_id 去重（会话总数落在 101~199 时第二页 offset 仍是 0，整页大面积重叠）；" +
      "按整页条数平移会把分割线推到真锚点下方",
  );
});

// ---------------- 「后发先至」一族（审计阶段 4 · 4.2，utils/staleGuard.ts） ----------------

/** 粗粒度剥掉 TS/Vue 的注释：形状判据必须只看代码，否则"注释里写了这个形状"会让守卫自己变红。 */
function stripComments(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^[ \t]*\/\/.*$/gm, "");
}

test("store 里不许再有「x.value = await api.foo()」这种直写（后发先至的根源形状）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const bad = st
    .split("\n")
    .map((l, i) => ({ l, n: i + 1 }))
    .filter(({ l }) => /\.value\s*=\s*await\s+(api|invoke)\./.test(l));
  assert.deepEqual(
    bad.map(({ l, n }) => `${n}: ${l.trim()}`),
    [],
    "IPC 无顺序保证：先发起的请求后回来就会用旧快照覆盖新状态（未读回退、红点亮回、\n" +
      "     刚收藏的条目从面板消失、进度条钉在 0%）。改走 utils/staleGuard 的 begin/isCurrent。\n" +
      "     注意本仓 useAppStore 还有几处同形状（device/shareDir/interfaces），多数是一次性初始化写、\n" +
      "     风险面不同，尚未按这条收掉 —— 但面积已被下一条'只许变小'的冻面判据钉住，长出新的即红。",
  );
});

/**
 * B-5 的"冻结半"（2026-09-26）。上一条约的是 useChatStore，而 `useAppStore` 今天仍有四处直写
 * （`device` 两处 / `shareDir` / `interfaces`，多为一次性初始化写，风险面与 chat 侧不同），
 * 按§十八 不在稳定任务里顺手改热路径 —— 于是先把**面积冻住**：
 * 修掉一处仍然绿（那是收敛），**长出第五处或换成新的 ref 就红**。
 * 两条断言各管一种 lie：同 ref 再加一处 ⇒ 计数红；引入新 ref ⇒ 名单红。
 */
test("useAppStore 的直写面冻在已知四处：长出第五处或新 ref 即红（B-5 冻结半）", () => {
  const st = stripComments(readFileSync(join(ROOT, "stores", "useAppStore.ts"), "utf8"));
  const hits = st
    .split("\n")
    .map((l, i) => ({ l: l.trim(), n: i + 1 }))
    .filter(({ l }) => /\.value\s*=\s*await\s+(api|invoke)\./.test(l));
  const FROZEN = ["device", "shareDir", "interfaces"];
  const novel = hits.filter(({ l }) => !FROZEN.some((ref) => l.startsWith(`${ref}.value`)));
  assert.deepEqual(
    novel.map(({ l, n }) => `${n}: ${l}`),
    [],
    `useAppStore 出现了冻结面之外的直写（冻结名单＝${FROZEN.join(" / ")}，当前共 ${hits.length} 处）。\n` +
      "     IPC 无顺序保证，旧响应会用旧快照盖掉新状态：新点要么走 utils/staleGuard 的 begin/isCurrent，\n" +
      "     要么按 useChatStore 那条判据收掉（那条不允许任何直写）。",
  );
  assert.ok(
    hits.length <= 4,
    `useAppStore 的直写点已从 4 处长到 ${hits.length} 处：\n` +
      hits.map(({ l, n }) => `     ${n}: ${l}`).join("\n"),
  );
});

test("组件侧的回填点必须各自过闸（旧形状一旦复现即红）", () => {
  const cases: [string, string, string][] = [
    // [文件, 必须出现的闸, 必须不出现的旧形状]
    ["components/message/ImageLightbox.vue", "resolveGuard.isCurrent", "apply(await "],
    ["components/MessageItem.vue", "summaryGuard.isCurrent", "deliverySummary.value = await invoke("],
    // 共享目录已交给按好友分键的 Query：守卫从 StaleGuard 换成「归属随数据一起缓存」。
    ["components/ShareDirectory.vue", "snapshot.value?.friendId", "downloadSharedFile(friendId()"],
  ];
  for (const [rel, need, forbidden] of cases) {
    const src = stripComments(readFileSync(join(ROOT, rel), "utf8"));
    assert.ok(src.includes(need), `${rel} 缺「${need}」：跨 IPC 的旧响应可以覆盖当前状态`);
    assert.ok(
      !src.includes(forbidden),
      `${rel} 又出现了「${forbidden}」：这是修之前的形状（旧请求直接落地 / 点击时才读当前会话）`,
    );
  }
});

// ---------------- 通知链路与图片重试（审计阶段 4 · 批次 g） ----------------

test("通知批次：先出队再查权限的那条链必须有「退回队列」的 catch", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const from = st.indexOf("function flushNotifications(");
  assert.ok(from >= 0, "找不到 flushNotifications");
  const fn = st.slice(from, st.indexOf("\n  }\n", from) + 4);
  assert.ok(fn.includes("notifyQueue.clear()"), "确认它仍是「先出队」的形状（判据的前提）");
  assert.ok(
    fn.includes("mergeNoticesInto(notifyQueue, entries)"),
    "出队与发出之间任何一步 reject 都会让整批通知凭空消失 —— 必须有退回队列的 catch",
  );
});

test("通知权限：必须区分「没问过」与「问过并被拒」，且用户点开关时强制重问", () => {
  const st = stripComments(readFileSync(join(ROOT, "stores", "useAppStore.ts"), "utf8"));
  assert.ok(
    /let notifyPermission: boolean \| null = null;/.test(st),
    "三态缓存：两个值会把「被拒」和「没问过」混为一谈 ⇒ 每个通知批次都重跑两次权限 IPC",
  );
  assert.ok(st.includes("if (!force && notifyPermission !== null) return notifyPermission;"));
  assert.ok(
    st.includes("await ensureNotifyPermission(true)"),
    "设置页开关是用户动作上下文：不能拿缓存的「上次被拒」挡死「后来在系统设置里放开」",
  );
});

test("start/stopNetwork 必须消费后端返回的快照（发起窗口收不到 runtime-changed）", () => {
  const st = stripComments(readFileSync(join(ROOT, "stores", "useAppStore.ts"), "utf8"));
  for (const call of ["api.startNetwork(bindIp)", "api.stopNetwork()"]) {
    const at = st.indexOf(`await ${call}`);
    assert.ok(at >= 0, `找不到 ${call} 的调用点`);
    const line = st.slice(st.lastIndexOf("\n", at - 1) + 1, st.indexOf("\n", at + call.length));
    assert.ok(
      line.includes("applyRuntimeSnapshot("),
      `${call} 的返回值被丢弃 ⇒ 本窗口 present/runtime 停更（后端刻意不回发给发起窗口）：${line.trim()}`,
    );
  }
});

test("图片重试不许再用查询串（blob:/data: 都不接受 query ⇒ 重试必然全败）", () => {
  const src = stripComments(readFileSync(join(ROOT, "components", "message", "MessageImageBubble.vue"), "utf8"));
  assert.ok(!src.includes("effectiveSrc"), "查询串版的 effectiveSrc 回来了：blob:/data: 上加 ?r=N 是无效地址");
  assert.ok(/:key="loadKey"/.test(src), "强制重取必须靠换 <img> 元素");
  const watchSrc = src.slice(src.indexOf("() => props.src"));
  assert.ok(watchSrc.includes("loadKey.value = 0"), "换图时必须把上一代的换代计数归零");
});

// ---------------- 重复初始化守卫（审计阶段 4 · 4.2，utils/initScope.ts） ----------------

test("chat.init() 必须先拆掉上一轮注册，且每条注册都要配对卸载", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const storeStart = st.indexOf("export const useChatStore");
  assert.ok(storeStart > 0, "找不到 useChatStore 定义");
  // 句柄必须在**模块作用域**：`acceptHMRUpdate` 换的是整个 store 实例，
  // 放在 setup 里的状态对"下一轮 init"就是一片空白，拆不到上一轮的东西。
  assert.ok(
    /let chatInitScope: InitScope \| null = null;/.test(st.slice(0, storeStart)),
    "chatInitScope 必须声明在 defineStore 之外（模块作用域）",
  );

  const initStart = st.indexOf("async function init()");
  const initBody = st.slice(initStart, st.indexOf("\n  return {", initStart));
  assert.ok(initStart > 0 && initBody.length > 500, "找不到 init() 函数体");
  assert.ok(
    initBody.indexOf("chatInitScope?.dispose()") > -1 &&
      initBody.indexOf("chatInitScope?.dispose()") < initBody.indexOf("bindEvents({"),
    "必须在任何注册之前拆掉上一轮（否则本轮注册会被自己拆掉）",
  );

  // 四类注册逐一配对（少一个 = 第二轮 init 起该事件跑两遍）
  assert.ok(
    /for \(const f of fns\) scope\.onDispose\(f\)/.test(initBody),
    "bindEvents 返回的 unlisten 必须逐个交给 scope 保管",
  );
  assert.ok(
    !/setInterval\(/.test(initBody) || /scope\.onDispose\(\(\) => clearInterval\(/.test(initBody),
    "init 里若有定时器必须交给 scope 保管（拓扑轮询已于 5.0.3 删除）",
  );
  assert.ok(
    /scope\.onDispose\(\(\) => document\.removeEventListener\("visibilitychange", onVisibility\)\)/.test(
      initBody,
    ),
    "visibilitychange 必须用具名 handler 才能成对摘除",
  );
  assert.ok(/listener\.unregister\(\)/.test(initBody), "onAction 的 PluginListener 必须显式注销");
  assert.ok(
    !/void onAction\(/.test(initBody),
    "`void onAction(...)` 会丢掉返回的 PluginListener ⇒ 回调永久挂在插件上",
  );

  const adds = (initBody.match(/\.addEventListener\(/g) ?? []).length;
  const removes = (initBody.match(/\.removeEventListener\(/g) ?? []).length;
  assert.equal(adds, removes, "init 里的 addEventListener 必须与 removeEventListener 一一对应");
});

test("app.init() 的注册必须全部配对（不许退回「只解绑 settings-changed」那半套守卫）", () => {
  const st = stripComments(readFileSync(join(ROOT, "stores", "useAppStore.ts"), "utf8"));
  const storeStart = st.indexOf("export const useAppStore");
  assert.ok(storeStart > 0, "找不到 useAppStore 定义");
  assert.ok(
    /let appInitScope: InitScope \| null = null;/.test(st.slice(0, storeStart)),
    "appInitScope 必须声明在 defineStore 之外（模块作用域），否则换实例后拆不到上一轮",
  );
  // 旧的那半套守卫（两个 setup 级变量）不得复活：它们随实例一起被 HMR 丢掉
  assert.ok(!st.includes("settingsUnlisten"), "settingsUnlisten 回来了 = 又变成「按变量各自解绑」");
  assert.ok(!st.includes("runtimeUnlisten"), "runtimeUnlisten 同上");

  const initStart = st.indexOf("async function init()");
  // 注意：st 已经剥过注释，切片只能切**代码**（切 `/** …` 里的文案会得到空函数体）
  const initBody = st.slice(initStart, st.indexOf("async function resetDefaults()", initStart));
  assert.ok(initStart > 0 && initBody.length > 500, "找不到 init() 函数体");
  assert.ok(
    initBody.indexOf("appInitScope?.dispose()") > -1 &&
      initBody.indexOf("appInitScope?.dispose()") < initBody.indexOf("await api.getSettings()"),
    "必须在任何注册之前拆掉上一轮",
  );
  // 六类注册逐一配对
  assert.ok(/scope\.onDispose\(\s*await api\.onSettingsChanged/.test(initBody), "settings-changed");
  assert.ok(/scope\.onDispose\(\s*await api\.onRuntimeChanged/.test(initBody), "runtime-changed");
  assert.ok(/scope\.onDispose\(watchSystemAppearance\(\)\)/.test(initBody), "系统外观监听");
  assert.ok(/scope\.onDispose\(watchKeyboard\(\)\)/.test(initBody), "键盘高度监听");
  assert.ok(/clearTimeout\(bluetoothTimer\)/.test(initBody), "2s 蓝牙兜底定时器");
  assert.ok(/clearTimeout\(runtimeTimer\)/.test(initBody), "500ms 运行状态兜底定时器");
  const adds = (initBody.match(/\.addEventListener\(/g) ?? []).length;
  const removes = (initBody.match(/\.removeEventListener\(/g) ?? []).length;
  assert.equal(adds, removes, "init 里的 addEventListener 必须与 removeEventListener 一一对应");

  // 两个 watch* 必须真的返回卸载函数（返回 void 的话上面那两条断言是空的）。
  // 切片必须**止于下一个 function**：给固定长度会溢到相邻函数身上，白拿一个 removeEventListener。
  for (const fn of ["watchSystemAppearance", "watchKeyboard"]) {
    const at = st.indexOf(`function ${fn}`);
    const body = st.slice(at, st.indexOf("function ", at + fn.length + 10));
    assert.ok(at > 0 && body.length > 50 && body.includes("removeEventListener"), `${fn} 必须返回真正的卸载函数`);
  }
});

test("「不打扰」判据只许有一份：未读记账与通知闸门都必须走 countsTowardUnread", () => {
  // 后端 `protocol.rs::is_non_notifying_kind` = 静默类 + system。前端此前两处各自用
  // `!isSilentKind` ⇒ 经广播来的系统消息（如「X 加入了群聊」）会 +1 未读并弹一条系统通知。
  const msgs = stripComments(readFileSync(join(ROOT, "utils", "messages.ts"), "utf8"));
  const store = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const apply = msgs.slice(
    msgs.indexOf("export function applyIncomingToConversations"),
    msgs.indexOf("export function unreadAnchorIndex"),
  );
  assert.ok(apply.length > 100, "找不到 applyIncomingToConversations 函数体");
  assert.ok(
    apply.includes("countsTowardUnread(m.kind)"),
    "未读记账与预览必须用 countsTowardUnread（system 不记账），不许退回 !isSilentKind",
  );
  // 反向也钉：`countsTowardUnread(x) || x.kind === "system"` 这种"补一个 or"的写法
  // 看着保留了新判据、实际把 system 又放回记账集合，所以整函数体里不许再出现旧判据。
  assert.ok(!apply.includes("isSilentKind"), "记账路径上不许再出现第二份「静默」判据");
  assert.ok(
    store.includes("if (!countsTowardUnread(rec.kind)) return;"),
    "通知闸门必须与未读同一份判据，否则「后端不打扰、手机照样弹通知」",
  );
  assert.ok(
    !store.includes("if (isSilentKind(rec.kind)) return;"),
    "通知闸门不许退回旧的 isSilentKind 单判据",
  );
});

test("「停滞」必须带得上原因：file-stalled 的 reason 要一路走到气泡文案", () => {
  // 只有蓝牙链路时大文件"保持 pending 等 LAN"，那句原因必须落到界面上 ——
  // 否则用户看到的是一句"网络停滞"，会去查网络，而网络没问题。
  const types = readFileSync(join(ROOT, "types.ts"), "utf8");
  const store = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const msg = stripComments(readFileSync(join(ROOT, "composables", "useMessageFile.ts"), "utf8"));
  assert.ok(/reason\?:\s*string/.test(types), "FileStalledInfo 必须带可选 reason（与 Rust 同形）");
  assert.ok(
    store.includes("setTransferStalled(p.transfer_id, p.stalled, p.reason"),
    "事件里的 reason 不许在半路被丢掉",
  );
  assert.ok(
    msg.includes("transferStallReason(t.id)"),
    "气泡必须优先显示原因、没有原因才回退通用「网络停滞」",
  );
  // 单一集合：停滞标记与原因必须存在同一个 Map 里（分两处存就一定有一边忘清）。
  // 2026-10-22（审计 D-5）把值从 `string | undefined` 换成 `{ reason, flaggedAt }`（要加有效期），
  // 这条原来钉的是**值类型的字面形状** —— 形状一变就红，而它真正要守的是语义。
  // 现在钉三条贴语义的：① 那一份 Map 同时装着原因与盖章时间；② 两个读出口都从这一份取；
  // ③ 不许退回 Set + 另立一张原因表。**这不是放宽**：三条里任何一条被破坏都会红，
  // 而原来那一条对「另立第二张表」这种真正的事故形状是放过的（它只比对一个类型字面量）。
  assert.ok(
    /const stalledTransfers = ref<Map<string,\s*\{[^}]*reason[^}]*flaggedAt[^}]*\}>>/.test(store),
    "stalledTransfers 必须是「id → {原因 + 盖章时间}」的同一份 Map",
  );
  assert.ok(
    (store.match(/stalledTransfers\.value\.get\(/g) ?? []).length >= 2,
    "isTransferStalled 与 transferStallReason 必须都从这一份集合读（分成两处就有一边忘清）",
  );
  assert.ok(
    !/const stalledTransfers = ref<Set</.test(store),
    "不许退回 Set + 另一张原因表（就是「停滞一直挂着」那一族的成因）",
  );
});

/**
 * §30 第二条回归（#82「自己创建的群任务在聊天里看不见」的**形状**）。
 *
 * 那条 bug 的机制只有一句话：命令返回的那条消息记录**没被塞进 store**，
 * 于是时间线（`ChatWindow` 过滤 `chat.messages`）里自然没有它 —— 后端一切正常、界面无症状。
 *
 * 判据不靠手抄名单，靠**两份权威事实源对账**：
 * - 哪些命令"返回一条消息记录"？由 `src/api/index.ts` 自己声明：包装体里写的是
 *   `invoke<MessageRecord>("cmd", …)`。加一个新命令 ⇒ 自动进名单，不需要有人记得改这里。
 * - 它在 store 里的每个调用点都必须把结果 `enqueueMessage(...)`。少一行 ⇒ 红。
 *
 * 覆盖面自证（不这么写就会"少扫一处照样绿"）：`api.<key>(` 在全文件的出现次数必须等于
 * 落在被扫描函数体里的次数 —— 调用点藏在函数体外（顶层、对象字面量、回调）会直接红，
 * 而不是安静地被跳过。
 */
test("返回 MessageRecord 的每条命令，调用点必须把结果 enqueueMessage（#82 的形状）", () => {
  const apiSrc = stripComments(readFileSync(join(ROOT, "api", "index.ts"), "utf8"));
  const apiLines = apiSrc.split("\n");
  const recKeys: string[] = [];
  for (let i = 0; i < apiLines.length; i += 1) {
    const head = apiLines[i].match(/^\s{2}(\w+):\s*\(/);
    if (!head) continue;
    for (let j = i; j < apiLines.length; j += 1) {
      if (j > i && /^\s{2}\w+:\s*\(/.test(apiLines[j])) break; // 走到下一个包装 ⇒ 这个不返回记录
      if (/invoke<\s*MessageRecord\s*>\(/.test(apiLines[j])) { recKeys.push(head[1]); break; }
    }
  }
  // 前提变了（改名、换了泛型写法）时报的是这条，而不是"扫到 0 个 ⇒ 于是没有任何可判的 ⇒ 绿"
  assert.ok(
    recKeys.length >= 8,
    `只认出 ${recKeys.length} 个返回 MessageRecord 的 api 包装（今天至少 8 个）`
    + " —— 解析前提变了，先修这条守卫再谈别的",
  );

  const storeSrc = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const storeLines = storeSrc.split("\n");
  // 函数体范围：`  function name(` / `  async function name(` 起，到下一条顶格两空格的 `}` 止
  const fns: Array<{ name: string; from: number; to: number }> = [];
  for (let i = 0; i < storeLines.length; i += 1) {
    const m = storeLines[i].match(/^\s{2}(?:async )?function (\w+)/);
    if (!m) continue;
    let end = storeLines.length - 1;
    for (let j = i + 1; j < storeLines.length; j += 1) {
      if (/^\s{2}\}/.test(storeLines[j])) { end = j; break; }
    }
    fns.push({ name: m[1], from: i, to: end });
  }
  assert.ok(fns.length > 20, `只切出 ${fns.length} 个函数体 —— 切分前提变了`);

  const inRange = new Map<string, number>();
  const missing: string[] = [];
  /**
   * 纯 invoke 转发层：调命令但**刻意不** enqueue —— 由调用方决定记录去哪儿。
   *
   * 2026-10-03 引入 `sendToBackend`（单聊/群聊分流共用）时撞上本守卫。它不是漏 enqueue：
   * `send()` 的两条路径（新建乐观气泡 / 重发时把旧 failed 原地转 sending）各自决定
   * 记录怎么处理，转发层若擅自 enqueue 会把重发路径那条旧气泡顶掉。
   * 白名单**按函数名**列，且必须写明理由 —— 加进来的人要能回答"凭什么"，
   * 而不是为了让门禁变绿随手加一行。
   */
  const FORWARD_ONLY = new Map<string, string>([
    ["sendToBackend", "单聊/群聊 invoke 分流的共用实现；记录去哪儿由调用方（新建 vs 重发）决定"],
  ]);
  /**
   * 原地替换层：调命令但**刻意不** enqueue，而是用 `replaceMessage` 覆盖同一条气泡。
   *
   * 2026-10-25 引入 `resend()`（后端 `resend_message`）时撞上本守卫。它不是漏写：
   * 重发**复用原 msg_id**，结果记录必须盖在旧那一条上；`enqueueMessage` 是追加，
   * 那样界面上会同时出现"已取消的原文"和"重发后的同一条"——正是 10-03 审计那格的形状。
   * 这里的自证改成"必须真的调 replaceMessage"，而不是放行一个什么都不做的函数。
   */
  const REPLACE_ONLY = new Map<string, string>([
    ["resend", "resend_message 复用原 msg_id：结果要 replaceMessage 覆盖旧气泡，enqueue 会变成两条"],
  ]);
  for (const fn of fns) {
    const body = storeLines.slice(fn.from, fn.to + 1).join("\n");
    for (const key of recKeys) {
      const hits = (body.match(new RegExp(`api\\.${key}\\(`, "g")) || []).length;
      if (!hits) continue;
      inRange.set(key, (inRange.get(key) ?? 0) + hits);
      if (FORWARD_ONLY.has(fn.name)) continue;
      if (REPLACE_ONLY.has(fn.name)) {
        assert.ok(
          /replaceMessage\(/.test(body),
          `${fn.name}() 被声明为"原地替换"，却没有 replaceMessage —— 那条消息记录会丢`,
        );
        continue;
      }
      if (!/enqueueMessage\(/.test(body)) missing.push(`${fn.name}() 调 api.${key} 却没 enqueueMessage`);
    }
  }
  const total = recKeys.reduce((n, k) => n + (storeSrc.match(new RegExp(`api\\.${k}\\(`, "g")) || []).length, 0);
  const scanned = [...inRange.values()].reduce((a, b) => a + b, 0);
  assert.equal(
    scanned, total,
    `有 ${total - scanned} 个调用点落在被扫描的函数体之外 ⇒ 这条守卫会静默漏判（覆盖面自证）`,
  );
  assert.ok(
    scanned >= recKeys.length,
    `今天判的调用点只有 ${scanned} 处，比返回记录的命令数 ${recKeys.length} 还少 ⇒ 名单在变大而没人调？先看上面那条`,
  );
  assert.deepEqual(missing, [], "这些调用点必须把返回的消息记录塞进 store：\n" + missing.join("\n"));

  // 白名单自证：每一条都必须**真的**还调着返回记录的命令，否则就是一条没用的豁免
  // （函数改名/重构后白名单会静默留着，"看起来有豁免、实际不豁免任何东西"）。
  for (const [name] of FORWARD_ONLY) {
    const at = storeSrc.search(new RegExp(`\\b${name}\\s*\\(`));
    assert.ok(at > 0, `白名单里的 ${name}() 在 store 里已经不存在了 —— 删掉白名单条目，别留一条空豁免`);
    assert.ok(
      recKeys.some((k) => new RegExp(`api\\.${k}\\(`).test(storeSrc)),
      `白名单里的 ${name}() 已不再调任何返回记录的命令 —— 同样该删掉这条豁免`,
    );
  }
  // 反向自证：白名单不许超过 3 条。膨胀到一半就说明它在被当成万能洞用。
  assert.ok(
    FORWARD_ONLY.size <= 3,
    `白名单已 ${FORWARD_ONLY.size} 条（上限 3）。若确实需要更多，先问「能不能不抽这一层」——` +
      `每一层转发都在削弱这条守卫的覆盖面。`,
  );
});
/**
 * 结构判据：store 的 `updateTodo` 转给命令的键集合，必须覆盖它自己 `patch` 声明的每一个键。
 *
 * 为什么必须机器钉（真实事故形状）：`category` 在 patch 类型里声明了、`api.updateGroupTodo`
 * 的入参里也有、后端命令与载荷都已支持，唯独 store 转发的那个对象字面量**少写一行** ⇒
 * 界面弹「已更新」的成功提示，而库里一字未动，重开弹窗就弹回原值。
 * 这条链上每一层单独看都"对"：TS 不会红（Partial 的键本来就可传可不传）、
 * 命令层收不到值就沿用库里那份（这是**设计**）、后端测试全绿 ⇒ 只有"键集合对账"看得见它。
 *
 * ⚠️ 判据故意**只核这一对**（`updateTodo` 的声明块 vs 它的转发块）：
 * 想把这套规则推广到所有 api 调用点，得先解决"怎么在不用 AST 的前提下不写出自造解析器的假阳性"
 * —— 这一版不做那件事，别把这条读成"所有 patch 都对过账"。
 */
test('store 的 updateTodo 不许漏转 patch 里声明过的键（category 那次事故的锁）', () => {
  // 用这份文件自己的 stripComments：注释里提到过那个键名，不剥就会自己命中自己
  const storeSrc = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const fnStart = storeSrc.indexOf("async function updateTodo(");
  assert.ok(fnStart >= 0, "找不到 updateTodo ⇒ 这条判据失去落点（改名要同步改这里）");
  const body = storeSrc.slice(fnStart, storeSrc.indexOf("enqueueMessage(rec)", fnStart) + 20);

  // 声明块：patch: Partial<{ ... }> = {}
  const declBlock = body.slice(body.indexOf("Partial<{"), body.indexOf("}> = {}"));
  assert.ok(declBlock.length > 20, "Partial 声明块没抠出来 ⇒ 形状变了，判据会空转");
  const declared = [...declBlock.matchAll(/^\s{6}(\w+):/gm)].map((m) => m[1]);

  // 转发块：api.updateGroupTodo(gid..., { key: ..., ... })
  const callAt = body.indexOf("api.updateGroupTodo(");
  assert.ok(callAt >= 0, "转发调用点没找到 ⇒ 同上");
  const argBlock = body.slice(body.indexOf("{", callAt), body.indexOf("});", callAt) + 2);
  const forwarded = [...argBlock.matchAll(/^\s{6}(\w+):/gm)].map((m) => m[1]);

  assert.ok(declared.length >= 7, `声明的键太少（${declared.length}）⇒ 抠到的不是那一块`);
  for (const k of declared) {
    assert.ok(forwarded.includes(k), `patch 声明了 ${k} 但没转发给命令 ⇒ 这一格改了等于没改`);
  }
  // 阳性对照：把 category 那一行从源码文本里摘掉，判据必须报缺
  const mutated = body.replace(/^\s*category: patch\.category,\n/gm, "");
  assert.notEqual(mutated, body, "对照那条替换没生效 ⇒ 这条对照什么都没测");
  const fwdMutated = [...mutated.slice(body.indexOf("{", mutated.indexOf("api.updateGroupTodo("))).matchAll(/^\s{6}(\w+):/gm)].map((m) => m[1]);
  assert.ok(!fwdMutated.includes("category"), "摘掉之后必须看不见 category ⇒ 否则判据是恒过的");
  assert.ok(!declared.every((k) => fwdMutated.includes(k)), "摘掉之后 declared ⊆ forwarded 必须被打破");
});

/**
 * 群历史那枚「低调的按钮」的三跳必须一路接得住（负责人 2026-10-16 追加手动同步那一格）。
 *
 * 为什么要单独判这一条：`chat.syncGroupHistoryNow` 这一跳已经被本文件开头的扫描器兜住
 * （界面引用的 store 成员必须在 store 里导出），但**组件之间的 emit 没有任何家**——
 * ChatHeader 声明了 `(e: "sync-history")`，而调用方漏写 `@sync-history` 时，
 * 表现是"按钮点下去什么都不发生"：编译过、类型过、门禁全绿，功能是一个零。
 * 那正是本仓最反对的静默形状，所以要在这里判，而不是等用户报"按钮坏了"。
 */
test("群历史按钮的 emit 必须有调用方接住，一路到命令名", () => {
  const header = readFileSync(join(ROOT, "components", "chat", "ChatHeader.vue"), "utf8");
  const win = readFileSync(join(ROOT, "components", "ChatWindow.vue"), "utf8");
  const store = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  const api = readFileSync(join(ROOT, "api", "index.ts"), "utf8");

  assert.match(header, /\(e: "sync-history"\): void;/, "ChatHeader 里那一声必须还声明着");
  assert.match(
    header,
    /@click="emit\('sync-history'\)"/,
    "按钮必须真的喊这一声（只留声明不喊 = 界面上一枚死图标）",
  );
  assert.match(win, /@sync-history="onSyncGroupHistory"/, "调用方必须接住这一声");
  assert.match(win, /await chat\.syncGroupHistoryNow\(/, "接住之后必须真交给 store");
  assert.match(store, /await api\.syncGroupHistoryNow\(/, "store 必须真调 api");
  assert.match(api, /invoke<string>\("sync_group_history_now"/, "api 必须打到那个命令名");

  // 非空转对照：把调用方那一行摘掉 ⇒ 必须判不出来（否则这六条是恒过的装饰）。
  const mutated = win.replace(/\n *@sync-history="onSyncGroupHistory"/, "");
  assert.notEqual(mutated, win, "对照那条替换没生效 ⇒ 这条对照什么都没测");
  assert.ok(
    !/@sync-history="onSyncGroupHistory"/.test(mutated),
    "摘掉之后必须看不见那一行 ⇒ 否则判据是恒过的",
  );
});

/**
 * 群任务窗口的实时订阅：快速切群时 `api.onMessageReceived` 的返回顺序没有保证。
 *
 * 旧实现是「await 之后直接 `groupTodosUnlisten = unlisten`」——两次切群交错时，
 * 先发起但后返回的那次会把新群的监听顶掉，自己却没有任何人持有 ⇒ 旧监听永远留在
 * 事件总线上（每条消息多一次全表重读），而且旧订阅的 150ms 定时器还可能被旧清理清掉。
 * 本仓的 `StaleGuard` 已由单测覆盖语义；这里只钉**接线**：store 真的用了它，
 * 且过期分支真的把监听摘掉、清理真的不再碰新群的定时器。
 */
test("群任务订阅：切群竞态必须让旧监听作废并摘除（接线判据）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const start = st.indexOf("async function watchGroupTodos(");
  assert.ok(start >= 0, "找不到 watchGroupTodos：改名要同步这条守卫");
  // 结束锚点用"下一个顶层函数"而不是具体的函数名：拆分后 send() 可能已经搬去别的模块，
  // 按名字找会把切片拉到另一个模块去（切片越大，越容易把别的函数的 `return () => {` 当成清理）。
  const end = st.indexOf("\n  async function ", start + 1);
  assert.ok(end > start, "找不到 watchGroupTodos 的结束锚点（下一个顶层函数）");
  const body = st.slice(start, end);

  assert.ok(
    body.includes('groupTodosWatchGuard.begin("groupTodos")'),
    "订阅开始必须先拿令牌（没有令牌就挡不住交错返回）",
  );
  const checks = [...body.matchAll(/groupTodosWatchGuard\.isCurrent\("groupTodos", token\)/g)];
  assert.ok(checks.length >= 3, `令牌校验应覆盖监听体/过期分支/清理三处，实际 ${checks.length}`);

  const stale = body.slice(body.indexOf("if (!groupTodosWatchGuard.isCurrent"));
  assert.ok(
    /unlisten\(\);\s*\n\s*return \(\) => \{\};/.test(stale),
    "过期分支必须立刻 unlisten 并返回空清理：只判断不摘 = 监听仍然漏在总线上",
  );

  const cleanup = body.slice(body.lastIndexOf("return () => {"));
  const guardAt = cleanup.indexOf("groupTodosWatchGuard.isCurrent");
  const clearAt = cleanup.indexOf("refresh.cancel()");
  assert.ok(guardAt >= 0 && clearAt > guardAt, "清理里的 cancel 必须在 isCurrent 之后（否则旧群会清掉新群的定时器）");

  // 非空转对照：把过期分支整段摘掉 ⇒ 上面的 unlisten 判据必须不再成立。
  const mutated = body.replace(/if \(!groupTodosWatchGuard\.isCurrent\("groupTodos", token\)\) \{[\s\S]*?return \(\) => \{\};\n    \}/, "");
  assert.notEqual(mutated, body, "对照替换没生效 ⇒ 这条对照什么都没测");
  assert.ok(!/unlisten\(\);\s*\n\s*return \(\) => \{\};/.test(mutated), "摘掉过期分支后必须看不见那条摘除 ⇒ 否则判据恒过");
});

/**
 * 取一个函数体：从起始锚点到下一个函数锚点。两个锚点都必须命中，
 * 命中不了就直接报错 —— 判据最怕的是"切片切空 ⇒ 什么都找不到 ⇒ 断言恒过"。
 */
function sliceFn(src: string, startAt: string, endAt: string, label: string): string {
  const s = src.indexOf(startAt);
  const e = src.indexOf(endAt);
  assert.ok(s >= 0, `${label}：起始锚点没命中 ⇒ 这个判据已经不知道自己在读什么`);
  assert.ok(e > s, `${label}：结束锚点没命中或顺序不对 ⇒ 同上`);
  return src.slice(s, e);
}

/** 数一个子串出现几次（不是"存在性"——存在性挡不住第二处）。 */
function count(hay: string, needle: string): number {
  return hay.split(needle).length - 1;
}

test("每批快照只许读这一批涉及的会话，不许遍历整份消息缓存（审计 R-17）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const body = sliceFn(st, "async function applyIncoming(", "function enqueueMessage(", "applyIncoming");

  // 全表遍历的两种写法：这条函数每帧可能跑一次，而缓存里是"全部会话 × 每会话上限"。
  assert.equal(count(body, "Object.values("), 0, "applyIncoming 里不许再按全表取会话");
  assert.equal(count(body, "Object.entries("), 0, "同上：Object.entries 也是一次全表遍历");
  // 换成按批取之后，两个出口各自只准有一个调用点（多一处就多一次全表）。
  assert.equal(count(body, "statusSnapshotFor("), 1, "送达状态快照必须且只能是那一份按批的");
  assert.equal(count(body, "existingIdsFor("), 1, "未读去重集必须且只能是那一份按批的");
  assert.equal(count(body, "const touched = new Set("), 1, " touched 只能算一次（两处算会漂）");

  // 非空转对照 ①：扫描器确实看得见这两个 token（本文件别处就有真用法）。
  assert.ok(count(st, "Object.entries(") >= 2, "对照失效：整份 store 里应当还有 Object.entries 的真用法");

  // 非空转对照 ②：把旧的全表遍历注回来，上面那条"0 次"必须立刻不成立。
  const mutated = body.replace(
    "const curStatus = statusSnapshotFor(",
    "const curStatus = (() => { const d = new Map<string, string>(); for (const l of Object.values(messages.value)) for (const m of l) d.set(m.msg_id, m.status); return d; })(); void statusSnapshotFor(",
  );
  assert.notEqual(mutated, body, "对照注入没生效 ⇒ 这条对照什么都没测");
  assert.ok(count(mutated, "Object.values(") > 0, "注入后必须能看见全表遍历 ⇒ 看不见就说明判据盯的不是这个形状");
});

test("message-failed 用事件自带的事实盖缓存，不再退化成一次整页重查（审计 R-29）", () => {
  const api = stripComments(readFileSync(join(ROOT, "api", "index.ts"), "utf8"));
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));

  // 两条事件按"带不带结论"分家：各走各的处理器，出现次数钉死。
  assert.equal(
    count(api, 'listen<MessageFailedInfo>("message-failed", (e) => h.onMessageFailed(e.payload))'),
    1,
  );
  assert.equal(count(api, "h.onMessageStatusChanged(e.payload.msg_id, e.payload.status)"), 1, "message-status-changed 只能有一处监听");
  assert.equal(count(st, "onMessageFailed:"), 1, "store 里这个处理器必须存在且只有一份");
  // 5.16.91：载荷带 `fail_code`，必须连原因一起盖（只盖 status = 气泡说不出为什么）。
  assert.equal(count(st, "markFailureInCache(messages.value, p.msg_id, p.fail_code)"), 1);

  // 非空转对照：把 message-failed 再接回状态变更那个处理器 ⇒ 两条计数必须同时错。
  const mutated = api.replace(
    "h.onMessageFailed(e.payload)",
    "h.onMessageStatusChanged(e.payload.msg_id, e.payload.status)",
  );
  assert.notEqual(mutated, api, "对照替换没生效 ⇒ 这条对照什么都没测");
  assert.equal(count(mutated, "h.onMessageFailed(e.payload)"), 0);
  assert.equal(count(mutated, "h.onMessageStatusChanged(e.payload.msg_id, e.payload.status)"), 2, "接回去就是第二处监听");
});

test("message-status-changed 带结论时必须盖全缓存，不许退化成只重查活跃会话（审计第 4 项）", () => {
  const api = stripComments(readFileSync(join(ROOT, "api", "index.ts"), "utf8"));
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));

  // 监听把载荷拆成两个实参：msg_id 与 status 都要到场（少一个就退回旧形状）。
  assert.equal(count(api, "h.onMessageStatusChanged(e.payload.msg_id, e.payload.status)"), 1);

  // 带结论那一支走 failed/cancelled 同一个家：全缓存盖状态。
  assert.equal(count(st, "markStatusInCache(messages.value, msgId, status)"), 1, "结论必须走全缓存那个家");
  // 处理器签名必须收 status（退回单参 = 载荷里的结论被丢掉）。
  assert.equal(count(st, "onMessageStatusChanged: (msgId, status) => {"), 1);

  // 非空转对照 ①：把全缓存盖状态退化成"只重查活跃会话" ⇒ 计数立刻不成立。
  //（这正是修复前的形状：没在看的会话缓存停到下次打开。）
  const mutated = st.replace(
    "markStatusInCache(messages.value, msgId, status);",
    "void loadMessages(activeConv.value ?? msgId);",
  );
  assert.notEqual(mutated, st, "对照注入没生效 ⇒ 锚点写法变了");
  assert.equal(count(mutated, "markStatusInCache(messages.value, msgId, status)"), 0);

  // 非空转对照 ②：监听把 status 丢掉（恒 null）⇒ 全缓存那一支永远走不到。
  const mutatedApi = api.replace(
    "h.onMessageStatusChanged(e.payload.msg_id, e.payload.status)",
    "h.onMessageStatusChanged(e.payload.msg_id, null)",
  );
  assert.notEqual(mutatedApi, api, "对照替换没生效 ⇒ 这条对照什么都没测");
  assert.equal(count(mutatedApi, "h.onMessageStatusChanged(e.payload.msg_id, e.payload.status)"), 0);
});

// ---------------- 「网络停滞」标记的回收（10-23 审计 P1-A） ----------------

/**
 * 三条文件终态事件都必须**收回** `stalledTransfers` 里那一格。
 *
 * 为什么这一格值得单独钉：`stalledTransfers` 是一个 Map，`isTransferStalled` 在每次渲染时
 * 都会查它。少清一处不会当场出错 —— 它只是**慢慢变长**：用户一晚上取消十次就积十格，
 * 而且那些 id 的 transfer 早就终态了。这种"只增不减"在截图与功能上都看不见，只有真机跑一晚上
 * 才发现（10-23 审计 P1-A 记的就是这一格）。
 *
 * 判据按**每个 handler 自己的函数体**取窗口：整份 store 里 `setTransferStalled(` 出现多次，
 * 拿整份文件数会让"漏一处"永远绿（同 `file_cancel_and_user_cancel_share_one_local_home`
 * 那条按臂体取窗口的理由）。
 */
test("★ 文件的三条终态事件都收回「网络停滞」标记（那个 Map 只清不涨）", () => {
  const store = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  /** 从某段起点截到下一个空行或 1200 字符，够覆盖 handler 开头那几行。 */
  const window = (from: string) => {
    const at = store.indexOf(from);
    assert.ok(at >= 0, `找不到 ${from} —— 改名/搬家时这里必须同步`);
    return store.slice(at, at + 1200);
  };
  assert.match(
    window("function onFileDone("),
    /setTransferStalled\(d\.transfer_id, false\)/,
    "onFileDone 必须收回停滞标记",
  );
  assert.match(
    window("function onFileFailed("),
    /setTransferStalled\(d\.transfer_id, false\)/,
    "onFileFailed 必须收回停滞标记",
  );
  assert.match(
    window("onFileCancelled: (transferId) =>"),
    /setTransferStalled\(transferId, false\)/,
    "onFileCancelled 必须收回停滞标记：否则取消过的每一条都永久留在那个 Map 里",
  );
});

/**
 * 两个一次性定时器也登记在 init 作用域上（10-23 审计 P3-E）。
 *
 * 它们的形状是"只排一次、开火即清、重复排程有 `!== null` 守卫"，所以单次不泄露；
 * 但 `init()` 会重跑（设置页的"重绑事件"入口），**已排队的那一发不会取消** ——
 * 它会落在新一代作用域里多跑一次。代价很小，但口径要与 `markReadTimer` 一致：
 * 作用域销毁就该把还排着的东西一起放掉。
 */
test("★ 一次性定时器在 init 作用域销毁时被取消（与 markReadTimer 同一条口径）", () => {
  const store = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  const at = store.indexOf("scope.onDispose(() => {");
  assert.ok(at >= 0, "init 作用域的那段 onDispose 不见了 ⇒ 本判据的锚点失效");
  const dispose = store.slice(at, at + 900);
  assert.ok(
    dispose.includes("clearTimeout(markReadTimer)"),
    "markReadTimer 必须在 init 作用域销毁时被 clearTimeout",
  );
  // 另外两个一次性定时器已随职责模块搬走。判据跟着搬，但两头都要钉：
  //   ① 入口的 onDispose 调用了模块的 cancel 函数；
  //   ② cancel 函数里真的 clearTimeout —— 否则"调一个空函数"也能绿（空转）。
  for (const [cancelFn, timer] of [
    ["cancelNotificationTimers", "notifyTimer"],
    ["cancelTransfersRepairTimer", "transfersRepairTimer"],
  ] as const) {
    if (dispose.includes(`${cancelFn}()`)) {
      const modAt = store.indexOf(`function ${cancelFn}(`);
      assert.ok(modAt >= 0, `${cancelFn} 的实现不见了 ⇒ 判据落空`);
      assert.ok(
        store.slice(modAt, modAt + 400).includes(`clearTimeout(${timer})`),
        `${cancelFn} 被调用，但函数体里没有 clearTimeout(${timer}) ⇒ 取消是空转`,
      );
    } else {
      assert.ok(
        dispose.includes(`clearTimeout(${timer})`),
        `${timer} 必须在 init 作用域销毁时被清除（就地 clearTimeout 或调用 cancel 函数）`,
      );
    }
  }
});

/**
 * 打开会话补建会话行的判据（2026-10-25 用户：「任务中心点去会话到不了对应的会话」）。
 *
 * 旧实现只给单聊补建：`conversations.some(...) || id.startsWith("group:")` ⇒ 群直接跳过。
 * 一个还没有会话行的群于是只换了 `activeConv`：左侧无高亮、标题无名字，看起来就是没到。
 * 现在群也走 `api.ensureConversation(id)`（后端按 `group:` 前缀取群名建行）。
 */
test("★ 打开会话：群没有会话行也要补建（任务中心「去会话」的根因）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const at = st.indexOf("async function openConversation(");
  const end = st.indexOf("const PAGE_SIZE = 100;", at);
  assert.ok(at >= 0 && end > at, "找不到 openConversation 的锚点");
  const body = st.slice(at, end);
  assert.ok(
    !/id\.startsWith\("group:"\)\s*\?\s*Promise\.resolve/.test(body),
    "群分支不许再跳过补建：那正是「只换 activeConv、列表没有行」的根因",
  );
  assert.ok(
    body.includes(".ensureConversation(id)"),
    "缺会话行时必须真的调 ensureConversation（群与单聊同一个出口）",
  );
});

/**
 * 任务中心快照必须跟着**消息通道**一起刷新（2026-10-25 用户实报：
 * 「给不在线的人发了文字，气泡是发送中，但任务中心没有那一行；关窗过一会儿才出现」）。
 *
 * 根因不是读模型，是刷新时机：`messageOps` 只在 `refreshTransfers()` 里拉，
 * 而发送成功/失败（离线时后端只入队、不发事件）与 Ack/取消都不会自动触发它。
 * 这里钉四个**出口**，少一个就会出现"事件里没有、快照也没拉"的空窗：
 *  ① 首次发送（含重发分支）成功后补拉；
 *  ② 同 id 重发成功后补拉；
 *  ③ Ack 到达（行该消失）；
 *  ④ 任意消息状态变更（取消/失败/送达）。
 */
test("★ 发送 / 重发 / Ack / 状态变更都会刷新任务中心快照（否则行不出现或不消失）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const sendStart = st.indexOf("async function send(");
  const sendEnd = st.indexOf("async function resend(", sendStart);
  assert.ok(sendStart >= 0 && sendEnd > sendStart, "找不到 send / resend 的锚点");
  const sendBody = st.slice(sendStart, sendEnd);
  assert.ok(
    (sendBody.match(/void refreshTransfers\(\);/g) ?? []).length >= 2,
    "首次发送与「原地重发旧气泡」两条成功路径都必须补拉任务中心快照",
  );
  const resendEnd = st.indexOf("async function sendToBackend(", sendEnd);
  const resendBody = st.slice(sendEnd, resendEnd);
  assert.ok(
    resendBody.includes("void refreshTransfers();"),
    "同 id 重发也必须在成功后补拉（否则 failed 行一直挂在任务中心）",
  );
  for (const [name, next] of [
    ["onPeers:", "onFriendRequest:"],
    ["onMessageAcked:", "onPeerRead:"],
    ["onMessageStatusChanged:", "onGroupDeliveryChanged:"],
    ["onGroupDeliveryChanged:", "onPeerStyle:"],
  ]) {
    const a = st.indexOf(name);
    const b = st.indexOf(next, a);
    assert.ok(a >= 0 && b > a, `找不到 ${name} 的锚点`);
    assert.ok(
      st.slice(a, b).includes("scheduleTransfersRepair()"),
      `${name} 里必须补拉一次任务中心快照（防抖 400ms）`,
    );
  }
});

/**
 * 批次 4A：拆分 store 之前先把**事件注册顺序**钉住。
 *
 * `bindEvents` 是并行 listen，顺序本身不保证后端投递顺序；但它是现有行为的可对照
 * 快照 —— 拆 store 时若有人在注册表里插一条/挪一条，必须显式改这份 golden，
 * 而不是“看起来只是搬代码”。
 */
test("bindEvents 注册顺序不变：35 个事件按现有顺序登记", () => {
  const api = stripComments(readFileSync(join(ROOT, "api", "index.ts"), "utf8"));
  const at = api.indexOf("export async function bindEvents(");
  assert.ok(at >= 0, "找不到 bindEvents");
  const end = api.indexOf("return unlisteners;", at);
  assert.ok(end > at, "找不到 bindEvents 的返回");
  const block = api.slice(at, end);
  const events = [...block.matchAll(/listen(?:<[^>]*>)?\(\s*["']([^"']+)["']/g)].map((m) => m[1]);
  assert.deepEqual(events, [
    "peers-updated",
    "friend-request",
    "friend-accepted",
    "friend-rejected",
    "friend-request-withdrawn",
    "friend-removed",
    "friend-key-changed",
    "friend-keys-synced",
    "friend-message-blocked",
    // Block 1 Case B（5.17.44）：历史 NULL 好友的身份锚从验签信封补齐 ⇒ 重拉好友表，
    // 好友详情里的安全码从"未验证"变为可查看。
    "friend-anchor-bound",
    "message-received",
    "message-acked",
    "group-message-acked",
    "peer-read",
    "group-read",
    "message-recalled",
    "message-render-changed",
    "file-progress",
    // J3-1（2026-11-20 旅程走查）：接收端对 Offer 回 ResumeFrom ⇒ 这次接收是续传，
    // 进度行文案换「续传中」。紧跟 file-progress 登记同族事件。
    "content-transfer-resumed",
    "file-stalled",
    "file-done",
    "file-failed",
    "file-cancelled",
    "updater-status",
    "message-status-changed",
    "group-delivery-changed",
    "message-failed",
    "peer-style-updated",
    "groups-updated",
    "group-history-progress",
    "group-member-removed",
    // 原有回调顺序不变，旧版重邀必须由本机单独确认。
    "legacy-group-reinvite",
    "content-audience",
    "notification-clicked",
    "data-cleared",
    "group-file-log",
  ], "事件注册顺序变了：拆分前先更新这份 golden，并解释为什么顺序变化不影响行为");
});

test("chat.init() 的 bindEvents 必须早于首轮业务刷新", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const start = st.indexOf("async function init()");
  const end = st.indexOf("\n  return {", start);
  assert.ok(start >= 0 && end > start, "找不到 init() 函数体");
  const body = st.slice(start, end);
  const bindAt = body.indexOf("await bindEvents({");
  assert.ok(bindAt >= 0, "init() 里没有 await bindEvents");
  for (const refresh of ["refreshPeers(", "refreshFriends(", "refreshConversations("]) {
    const at = body.indexOf(refresh, bindAt);
    assert.ok(at > bindAt, `${refresh} 必须排在 bindEvents 之后（启动窗口期事件不许丢）`);
  }
});

test("启动提及恢复必须先于 initialized，last 恢复必须避开深链", () => {
  const store = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));
  const restoreAt = store.indexOf("api.getActiveMentionConvs()");
  const initializedAt = store.indexOf("initialized.value = true", restoreAt);
  assert.ok(restoreAt >= 0 && initializedAt > restoreAt, "durable mention 恢复必须先于 initialized");

  const layout = stripComments(readFileSync(join(ROOT, "layouts", "ResponsiveLayout.vue"), "utf8"));
  assert.ok(layout.includes("() => [chat.initialized, route.name] as const"));
  assert.ok(layout.includes("if (!ready || startupRestoreChecked) return;"), "last 恢复只能等初始化并执行一次");
  assert.ok(layout.includes('if (name !== "conversation") chat.restoreLastConversation();'), "深链必须优先于 last 恢复");
});

/** 取一个顶层函数体（从签名到「下一个两空格缩进的 `}`」）——只用于结构守卫。 */
function storeFnBody(st: string, signature: string): string {
  const start = st.indexOf(signature);
  assert.ok(start >= 0, `找不到 ${signature} ⇒ 结构守卫失明`);
  const end = st.indexOf("\n  }", start);
  assert.ok(end > start, `找不到 ${signature} 的结尾 ⇒ 结构守卫失明`);
  return st.slice(start, end);
}

/**
 * 乐观更新判据的**落地**守卫（5.16.91）。
 *
 * 用户要求：判据必须落在一处真源（`useChatStore.ts` 注释块 + `@/utils/optimistic` 纯函数），
 * 且**乐观层只改前端投影**，不得绕过库里 `WHERE status NOT IN (...)` 的硬终态守卫。
 *
 * 为什么这些断言值得钉：它们都不是"代码看起来像不像"，而是三条会静默出错的边界：
 *  ① 判据只活在 ADR 里 ⇒ 下一个人新增动作时看不见，回到"拍脑袋乐观"；
 *  ② `api.markRead` 长出第二个调用点 ⇒ 各自清未读、各自回滚，未读数会翻倍；
 *  ③ 失败落定按 `local_id` 去命中"真实行" ⇒ 真实成功会被迟到失败改掉 msg_id。
 */
test("乐观更新判据落在 store 注释块，且回滚只走纯判据（5.16.91）", () => {
  const raw = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  const st = stripComments(raw);

  // ① 判据必须真的落在代码旁（`stripComments` 会把注释删掉，所以这里读原文）。
  for (const needle of [
    "乐观更新判据（5.16.91，唯一真源）",
    "本地一次写库/入队成功即成立",
    "失败能否干净回滚",
    "状态是否必须以对方/远端为真",
    "当前所有异步动作 → 归类",
  ]) {
    assert.ok(raw.includes(needle), `判据注释块缺「${needle}」⇒ 新增动作时没有一处可查的真源`);
  }

  // ② 已读回执只有一个发起口：`api.markRead` 只能出现在 `sendReadReceipt` 里。
  assert.equal(count(st, "api.markRead("), 1, "已读回执只能有一个发起口（多一处 = 未读会被两边各清一次）");
  const receipt = storeFnBody(st, "function sendReadReceipt(");
  assert.equal(count(receipt, "api.markRead("), 1, "`api.markRead` 必须在 sendReadReceipt 内");
  // 失败回滚必须是**加回**旧值，而不是赋回：await 期间新到的消息不能被吞掉。
  assert.equal(count(receipt, "rollbackUnread(conv.unread, previous)"), 1);
  // 只有「最新一次尝试」才能回滚（乱序：旧请求的失败不许再点亮红点）。
  // 5.16.92 起判据抽到了 `optimistic.ts` 的 `isLatestReadSeq`（可在 node:test 里直接跑），
  // store 只负责把「当前槽位」喂进去 —— 这里钉住调用点，防止有人又把比较写回闭包。
  assert.ok(
    receipt.includes("isLatestReadSeq(markReadSeq.get(convId), seq)"),
    "缺少「仅最新一次回滚」的序列守卫（或它又被抄回了 store 闭包）",
  );

  // ③ 本地清零只有一个家。
  assert.equal(count(st, "conv.unread = 0"), 1, "`conv.unread = 0` 只许出现在 clearUnreadLocally");

  // ④ 乐观层的失败落定：严格同 `msg_id` + 仍 `sending`；不许按 `local_id` 命中真实行。
  const fail = storeFnBody(st, "function failOptimistic(");
  assert.ok(fail.includes("pendingRollbackIndex(pending, msgId)"), "待落地批次必须走 optimistic.ts 的严格索引");
  assert.ok(fail.includes("findByMsgId(messages.value[convId], msgId)"), "已在列表的行必须走 optimistic.ts 的唯一查找");
  assert.equal(count(fail, "canApplyOptimisticFailure("), 2, "两条路径都必须过同一道严格判据（同 msg_id + 仍 sending）");
  assert.equal(count(fail, "replaceOptimistic("), 0, "不许用 replaceOptimistic（它会按 local_id 命中真实行）");

  // ⑤ 文件被拒时整条收回，不许再插 `file-failed-*` 幽灵气泡。
  const fileFn = storeFnBody(st, "async function sendFileTo(");
  assert.ok(fileFn.includes("dropOptimistic(convId, optimistic.msg_id)"), "sendFileTo 失败必须整条收回投影");
  assert.equal(count(fileFn, "file-failed-"), 0, "拒绝发生在写库之前：留一条 file-failed-* 就是幽灵消息");

  // 非空转对照：把严格判据换成按 local_id 找行 ⇒ 上面那条必须立刻不成立。
  const mutated = fail.replace("canApplyOptimisticFailure(m, msgId)", "!!m.local_id");
  assert.notEqual(mutated, fail, "对照注入没生效 ⇒ 这条对照什么都没测");
  assert.equal(count(mutated, "canApplyOptimisticFailure("), 1, "对照后必须少一处（说明被量到的是真的判据）");
});

/**
 * 第二批乐观（表情回应 / 撤回，5.16.93）的落地守卫。
 *
 * 与第一批同一条边界：**乐观层只改前端投影**，后端命令仍是唯一写入口；
 * 回滚判据只许住在 `@/utils/optimistic`，store 里不再手写"找一行/删一行"。
 */
test("第二批乐观（表情回应 / 撤回）只动投影，回滚判据只走 optimistic.ts（5.16.93）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));

  // 表情回应：投影先上屏 → 真实结果按临时 msg_id 替换 → 失败整条收回
  const rx = storeFnBody(st, "async function sendDmReaction(");
  assert.ok(rx.includes("enqueueMessage(optimistic)"), "乐观投影必须先入时间线");
  assert.ok(
    rx.includes("replaceMessage(friendId, msgId, rec)"),
    "真实结果必须替换临时行（直接再入队一条会出现两条）",
  );
  assert.ok(rx.includes("dropOptimistic(friendId, msgId)"), "同步失败必须整条收回投影");
  assert.ok(rx.includes("dropOptimisticOp(msgId)"), "任务中心的临时行也要一起收回");
  assert.equal(count(rx, "api.sendMessage("), 1, "乐观层不新增后端写命令：只复用 send_message");

  // 临时行的摘除只认 msg_id（真实先到时摘不到真实行）
  const drop = storeFnBody(st, "function dropOptimisticOp(");
  assert.ok(drop.includes("dropByMsgId(messageOps.value, msgId)"), "摘除必须走纯判据");
  const show = storeFnBody(st, "function showOptimisticOp(");
  assert.ok(show.includes("o.msg_id !== op.msg_id"), "已存在的同 id 行不许重复插入");

  // 撤回：先投影 → 失败按三条件还原（settled / 同 msg_id / 仍是 recalled）
  const rc = storeFnBody(st, "async function recallMessage(");
  assert.ok(
    rc.includes("recallRollbackTarget(now.rec, projection.before, projection.settled)"),
    "回滚必须走纯判据（真实事件先到 / 重复失败 / 目标换人都不许还原）",
  );
  assert.ok(rc.includes("findFirstMessageById("), "行位置必须走 utils/messages 的家，不许手写 findIndex");
  assert.equal(count(rc, "api.recallDirectMessage("), 1, "后端仍是唯一写入口");
  assert.equal(count(rc, "kind: \"recalled\""), 1, "乐观投影只改这一次");

  const recalled = storeFnBody(st, "function onMessageRecalled(");
  assert.ok(
    recalled.includes("pendingProjection.settled = true"),
    "真实事件先到调用方 await 返回时必须标记落定，否则迟到失败会把对方认账的撤回翻回去",
  );

  // 乐观层不许绕过后端终态守卫（`WHERE status NOT IN (...)` 住在 Rust；TS 侧不直接写库）
  for (const [name, fn] of [
    ["sendDmReaction", rx],
    ["recallMessage", rc],
  ] as const) {
    assert.ok(!/UPDATE\s+messages/i.test(fn), `${name} 不许直接改库`);
    assert.ok(!fn.includes("status = '"), `${name} 不许改写后端状态字段`);
  }

  // 非空转对照：把纯判据换成一个恒真判断 ⇒ 上面那条必须立刻不成立
  const mutated = rc.replace(
    "recallRollbackTarget(now.rec, projection.before, projection.settled)",
    "projection.before",
  );
  assert.notEqual(mutated, rc, "对照注入没生效 ⇒ 这条对照什么都没测");
  assert.ok(!mutated.includes("recallRollbackTarget("), "对照后必须少一处");
});

/**
 * 第三批乐观（强提醒 / 合并转发，5.16.94）的落地守卫。
 *
 * 这两类都不靠气泡表达"正在发"：`remind`（含抖动）不进时间线，`merge` 虽有气泡，
 * 但排队/判死同样要能在任务中心查到。所以临时行必须在 `send()` 里建、
 * 成功与失败两条路径都要摘 —— 摘晚一步就会在任务中心留一条永不落的幽灵。
 */
test("第三批乐观（强提醒 / 合并转发）的临时行只认 tmp id，失败必摘（5.16.94）", () => {
  const st = stripComments(readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts")));

  const send = storeFnBody(st, "async function send(");
  assert.ok(
    send.includes('kind === "remind" || kind === "merge" ? optimistic.msg_id : null'),
    "只有这两类需要额外建任务中心临时行（其余 kind 的气泡已足够）",
  );
  assert.ok(send.includes("showOptimisticOp("), "投影必须在 await 之前上屏（否则等后端回来才可见）");
  assert.ok(
    send.includes("isNudgePayload(content)"),
    "抖动位必须从载荷解析（不能按文案猜），坏载荷按 false",
  );
  assert.equal(
    count(send, "dropOptimisticOp(optimisticOpId)"),
    2,
    "成功与失败两条路径都必须摘临时行；少一条就留幽灵",
  );
  // 只看"新建发送"这一段（重发分支在前面另有一次 refreshTransfers，不能当基准）
  const fresh = send.slice(send.indexOf("enqueueMessage(optimistic)"));
  assert.ok(
    fresh.indexOf("dropOptimisticOp(optimisticOpId)") < fresh.indexOf("void refreshTransfers()"),
    "必须先摘临时行、再拉快照：反过来的话真实行会被迟到的 temp 摘掉",
  );

  // 群聊目标也必须能建成行（群提醒/合并转发都是群动作）
  const row = storeFnBody(st, "function optimisticOpRow(");
  assert.ok(row.includes('convId.startsWith("group:")'), "群会话必须派生 group_id");
  assert.ok(row.includes("peer_id: groupId ? null : convId"), "群行不许把 group: 前缀塞进 peer_id");

  // 判死要抛具名码：调用点的 toastError 靠码翻人话，而不是读一串 English/裸码
  const remind = storeFnBody(st, "async function sendReminder(");
  assert.ok(remind.includes('rec.status === "failed"'), "返回 failed 必须当成失败处理");
  assert.ok(remind.includes("code=${rec.fail_code"), "必须把后端码交给 classifyError");
  const shake = storeFnBody(st, "async function shakeConversation(");
  const failAt = shake.indexOf('rec.status === "failed"');
  const noticeAt = shake.indexOf("showNudgeNotice(");
  assert.ok(failAt >= 0, "抖动必须检查判死");
  assert.ok(noticeAt > failAt, "「已向对方发送」必须在判死检查之后：否则抖了但对方没反应");

  // 非空转对照：把这两类从临时行条件里删掉 ⇒ 上面第一条必须立刻不成立
  const mutated = send.replace(
    'kind === "remind" || kind === "merge" ? optimistic.msg_id : null',
    "null",
  );
  assert.notEqual(mutated, send, "对照注入没生效 ⇒ 这条对照什么都没测");
  assert.ok(!mutated.includes('kind === "remind" || kind === "merge"'), "对照后必须少一处");
});

/**
 * 判据聚合器自证（反例能力）：chat store 拆成"入口 + 模块"之后，所有静态判据都改读
 * `readChatStoreSrc()`。如果这个聚合器悄悄少读了模块（目录名改了、过滤器写错），
 * 上面那一大批断言会集体变成"找不到锚点"的假红 —— 或者更糟，某些存在性断言直接空转。
 * 所以这里同时钉住：① 入口在场；② 模块正文也真的在场；③ 聚合串确实比入口长。
 */
test("chat store 判据聚合器不是空转：入口与模块正文都必须在场", () => {
  const entry = readFileSync(join(ROOT, "stores", "useChatStore.ts"), "utf8");
  const src = readChatStoreSrc(join(ROOT, "stores", "useChatStore.ts"));
  assert.match(src, /export const useChatStore = defineStore/, "入口文件没被读进来");
  assert.match(src, /function notifyBody\(/, "通知模块正文没被读进来（`stores/chat/` 的过滤器或目录名变了？）");
  assert.ok(src.length > entry.length + 500, `聚合串只比入口多 ${src.length - entry.length} 字符 ⇒ 模块几乎没读到`);
  // 反向对照：聚合串不是"什么都匹配"的万能文本
  assert.ok(!src.includes("function __nonexistent_probe__("), "聚合串把不存在的符号也当命中 ⇒ 上面的断言是空转");
});


// ---------------- P3：chat 模块返回名登记 / 不重复 ----------------
test("P3：各 chat 模块返回的动作名不重复，且每个模块都注册进 apiRegistry", () => {
  const chatDir = join(ROOT, "stores", "chat");
  const storeSrc = readFileSync(join(ROOT, "stores", "useChatStore.ts"), "utf8");
  const seen = new Map<string, string>();
  const dupes: string[] = [];
  for (const file of readdirSync(chatDir).filter((f) => f.endsWith(".ts") && f !== "runtime.ts" && !f.endsWith(".test.ts") && !f.endsWith(".spec.ts"))) {
    const src = readFileSync(join(chatDir, file), "utf8");
    assert.ok(
      new RegExp(`Object\\.assign\\(apiRegistry,\\s*\\w*${file.replace(".ts", "")}Module\\)`).test(storeSrc)
        || storeSrc.includes(`Object.assign(apiRegistry, ${file.replace(".ts", "")}Module)`),
      `${file} 未被注册进 apiRegistry（模块名推导或接线变了？）`,
    );
    const at = src.lastIndexOf("\n  return {");
    if (at < 0) continue;
    const tail = src.slice(at + "\n  return {".length);
    const close = tail.indexOf("\n  };");
    const block = (close >= 0 ? tail.slice(0, close) : tail)
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/\/\/[^\n]*/g, "");
    for (const line of block.split("\n")) {
      const m = /^\s*([A-Za-z_]\w*)\s*,?/.exec(line);
      if (!m) continue;
      const name = m[1];
      if (seen.has(name)) dupes.push(`${name}（${seen.get(name)} 与 ${file}）`);
      else seen.set(name, file);
    }
  }
  assert.deepEqual(dupes, [], `模块返回名重复会互相覆盖：${dupes.join(" / ")}`);
});

test("P3：ctx.api 跨模块调用的名字都在 ChatApi 接口中登记", () => {
  const chatDir = join(ROOT, "stores", "chat");
  const runtime = readFileSync(join(chatDir, "runtime.ts"), "utf8");
  const iface = runtime.slice(runtime.indexOf("export interface ChatApi {"), runtime.indexOf("export interface ChatContext"));
  const declared = new Set([...iface.matchAll(/^\s{2}([A-Za-z_]\w*):/gm)].map((m) => m[1]));
  const used = new Set<string>();
  for (const file of readdirSync(chatDir).filter((f) => f.endsWith(".ts") && f !== "runtime.ts" && !f.endsWith(".test.ts") && !f.endsWith(".spec.ts"))) {
    const src = readFileSync(join(chatDir, file), "utf8");
    for (const m of src.matchAll(/const\s*\{([^}]*)\}\s*=\s*ctx\.api/g)) {
      const block = m[1].replace(/\/\/[^\n]*/g, "");
      for (const n of block.matchAll(/[A-Za-z_]\w*/g)) used.add(n[0]);
    }
  }
  const missing = [...used].filter((n) => !declared.has(n)).sort();
  assert.deepEqual(missing, [], `ChatApi 接口缺登记：${missing.join(", ")}`);
});
