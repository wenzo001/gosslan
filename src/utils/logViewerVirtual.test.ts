import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const read = (name: string) =>
  readFileSync(join(import.meta.dirname, "..", "components", name), "utf8");
/** 外壳（独立窗 / 移动页两种）—— 虚拟器与滚动容器住在这里。 */
const SHELL = read("LogViewer.vue");
/** 行模板（2026-10-29 审计 DUP-05 后只有一个家）—— `v-html` 与 `v-memo` 住在这里。 */
const ROWS = read("LogRows.vue");

test("日志列表：长列表走 TanStack Virtual，行模板只有一份", () => {
  assert.match(SHELL, /useVirtualizer\(/, "必须用成熟的虚拟化原语");
  // 两个外壳各挂一处同一份行组件；行模板本身只许存在一份（原先是两壳各抄一遍逐字相同的 4 个 v-html）。
  assert.equal(
    (SHELL.match(/<LogRows\s/g) ?? []).length,
    2,
    "独立窗与移动页两条外壳都要挂 <LogRows>（少一个 = 那一档外壳没有列表）",
  );
  assert.equal(
    (ROWS.match(/v-for="v in items"/g) ?? []).length,
    1,
    "虚拟行模板必须只有一份（被抄回第二份 = 两种窗口的渲染判据从此分叉）",
  );
  assert.equal(
    (SHELL.match(/v-html=/g) ?? []).length,
    0,
    "外壳里又长出 v-html= ⇒ 行模板被抄回第二份了",
  );
  assert.ok(!/v-for="r in mergedRows"/.test(SHELL), "不许退回整表 v-for");
  assert.match(ROWS, /:data-index="v\.index"/, "measureElement 要靠 data-index 找回行下标");
  assert.match(ROWS, /:ref="measure"/, "每行必须交给 TanStack 实测高度（外壳把 measureRow 传进来）");
  assert.match(SHELL, /:measure="measureRow"/, "外壳必须把实测函数接到行组件上");
  assert.match(SHELL, /getItemKey:/, "键要跟日志行而不是数组下标，过滤/刷新时才不会整列重测");
});

/**
 * `v-memo` 少一个字段不报错、不崩，只让那一格在 2 秒轮询后仍画旧值（用户看到的是"日志没更新"）。
 * 这条把"模板里真正渲染的字段"与"memoDeps 里列的判据"逐项比 —— 新增字段忘了加进依赖会当场红。
 */
test("LogRows：模板里渲染的每个 row 字段都必须进 v-memo 判据", () => {
  const rendered = new Set([...ROWS.matchAll(/\bv\.row\.(\w+)/g)].map((m) => m[1]));
  assert.ok(rendered.size >= 4, `只解析到 ${rendered.size} 个渲染字段 ⇒ 提取器坏了`);
  const at = ROWS.indexOf("function memoDeps");
  assert.ok(at > 0, "找不到 memoDeps（判据会空转）");
  const listed = new Set(
    [...ROWS.slice(at, ROWS.indexOf("]", ROWS.indexOf("[", at))).matchAll(/\br\.(\w+)/g)].map((m) => m[1]),
  );
  assert.ok(listed.size >= 4, `memoDeps 里只解析到 ${listed.size} 个判据 ⇒ 提取器坏了`);
  const missing = [...rendered].filter((f) => !listed.has(f)).sort();
  assert.deepEqual(missing, [], `这些字段渲染了却没进 v-memo 判据 ⇒ 永远不会刷新：${missing.join(", ")}`);
});

test("LogViewer：过滤变化回到顶部（结果变短时不会落在越界滚动位）", () => {
  assert.match(
    SHELL,
    /watch\(\[trimmedFilter, levelFilter\],\s*\(\)\s*=>\s*\{[\s\S]{0,240}virtualizer\.value\.measure\(\)[\s\S]{0,240}virtualizer\.value\.scrollToOffset\(0\)/,
    "过滤值（词或级别）一变就清测量缓存并 scrollToOffset(0)",
  );
});

/**
 * 开发环境日志窗口白屏的真实根因（2026-10-19）：
 * `useVirtualizer` 的 options 是一个 computed，Vue dev 构建会在 setup 期间**立即求值**
 * `count: mergedRows.value.length`；如果 `mergedRows` 声明在后面，就抛
 * `Cannot access 'mergedRows' before initialization`（TDZ），LogViewer 整棵子树退化成
 * 注释节点 ⇒ 窗口空白；生产构建晚一步求值，所以看起来正常。
 * 这条钉住声明顺序，防止以后把 `rows`/`mergedRows` 再挪到 virtualizer 之后。
 */
test("LogViewer：virtualizer 依赖的 mergedRows 必须先于 useVirtualizer 声明（dev TDZ 白屏）", () => {
  assert.match(SHELL, /count:\s*mergedRows\.value\.length/, "virtualizer 的 count 依赖 mergedRows");
  // 独立窗与移动页两条外壳各有一个滚动容器；少挂一个，virtualizer 就拿不到滚动元素，
  // 工具栏显示 N 条而列表区永远空白（2026-10-19 实测）。
  assert.equal(
    (SHELL.match(/ref="logOs"/g) ?? []).length,
    2,
    "独立窗与移动页都必须挂 logOs（统一滚动容器），否则虚拟列表没有滚动元素",
  );
  const rowsAt = SHELL.indexOf("const rows = computed(");
  const mergedAt = SHELL.indexOf("const mergedRows = computed(");
  const virtualAt = SHELL.indexOf("useVirtualizer(");
  assert.ok(rowsAt >= 0 && mergedAt >= 0 && virtualAt >= 0, "三个锚点都必须命中");
  assert.ok(rowsAt < virtualAt, "rows 必须先于 useVirtualizer 声明");
  assert.ok(mergedAt < virtualAt, "mergedRows 必须先于 useVirtualizer 声明（dev 立即求值 count）");
});

test("LogViewer：顶部跟随与 prepend 锚定接到纯状态机和稳定 key+offset 恢复", () => {
  assert.match(SHELL, /reduceLogFollowLatest\(/, "跟随意图必须走可单测状态机");
  assert.match(SHELL, /resolveLogAnchorScrollTop\(/, "prepend 必须按 key+offset 恢复");
  assert.match(SHELL, /normalizeLogAnchorOffset\(hit\.top, contentInsetTop\)/, "DOM 锚点必须扣掉 OverlayScroll content padding");
  assert.match(SHELL, /anchorTo:\s*"end"/, "虚拟器先按当前可见行锚定");
  assert.match(SHELL, /source:\s*"user"/, "只有真实用户滚动能改跟随状态");
  assert.match(SHELL, /@click="backToTop"/, "回到顶部是显式用户动作");
  assert.doesNotMatch(SHELL, /const selectedRow = computed\(/, "详情不能再从轮询后的 mergedRows 现算");
});

test("LogViewer：详情点选即冻结快照，过滤隐藏只提示不销毁", () => {
  assert.match(SHELL, /captureLogDetailSnapshot\(row, index \+ 1, Date\.now\(\)\)/);
  assert.ok((SHELL.match(/:row="selectedSnapshot"/g) ?? []).length >= 3, "两种外壳都必须渲染同一份不可变快照");
  assert.ok((SHELL.match(/:hidden="selectedHidden"/g) ?? []).length >= 3, "隐藏选中行时详情仍保留并显示提示");
  const detail = read("LogDetailPanel.vue");
  assert.match(detail, /row:\s*LogDetailSnapshot/);
  assert.match(detail, /data-log-detail-hidden-notice/);
  assert.match(detail, /data-log-detail-line-number/);
  assert.match(detail, /data-log-detail-captured-time/);
});

test("LogViewer：真实浏览器探针可读跟随、锚点、scrollTop 与详情快照身份", () => {
  for (const hook of [
    "data-log-follow",
    "data-log-anchor-key",
    "data-log-scroll-top",
    "data-log-back-to-top",
    "data-log-follow-status",
  ]) {
    assert.ok(SHELL.includes(hook), `缺少浏览器可验证钩子 ${hook}`);
  }
  const detail = read("LogDetailPanel.vue");
  for (const hook of [
    "data-log-detail-key",
    "data-log-detail-line",
    "data-log-detail-count",
    "data-log-detail-timestamp",
    "data-log-detail-captured-at",
  ]) {
    assert.ok(detail.includes(hook), `缺少详情快照钩子 ${hook}`);
  }
});
