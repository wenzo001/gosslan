import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  parseReleaseNotes,
  compareSemver,
  selectUpgradeSections,
  decideReleaseNotesAutoShow,
  pickReleaseNotes,
  canShowReleaseNotesNow,
  resolveReleaseNotesStartup,
  seenOnReleaseNotesClose,
  type ReleaseNoteSection,
} from "./releaseNotes.ts";
import {
  readSeenVersion,
  writeSeenVersion,
  hasLegacyAppData,
  RELEASE_NOTES_SEEN_KEY,
  LEGACY_APP_DATA_KEYS,
} from "./releaseNotesStorage.ts";
import { createSafeStorage } from "./safeStorage.ts";
import { EN_CHANGELOG } from "../data/releaseNotesEn.ts";
// @ts-ignore JS 工具脚本无类型声明
import { notesForRelease } from "../../scripts/updater-manifest.mjs";

const ROOT = join(import.meta.dirname, "..", "..");
const CHANGELOG = readFileSync(join(ROOT, "CHANGELOG.md"), "utf8");

function sec(version: string, date = "2026-12-15", body = `body ${version}`): ReleaseNoteSection {
  return { version, date, body };
}

test("parseReleaseNotes：只认版本节，Unreleased/历史摘要不产生节，同名取第一份", () => {
  const md = [
    "# Changelog",
    "## [Unreleased]",
    "unreleased body",
    "## [7.19.0] - 2026-12-15",
    "first 7.19",
    "## [7.18.0] - 2026-12-11",
    "body 7.18",
    "## [7.19.0] - 2026-12-15",
    "dup 7.19",
    "## 历史版本摘要（7.14.2 及更早）",
    "history text",
  ].join("\n");
  const got = parseReleaseNotes(md);
  assert.deepEqual(
    got.map((s) => [s.version, s.date, s.body]),
    [
      ["7.19.0", "2026-12-15", "first 7.19"],
      ["7.18.0", "2026-12-11", "body 7.18"],
    ],
  );
  assert.deepEqual(parseReleaseNotes(""), []);
});

test("compareSemver / selectUpgradeSections：数字比较与非法输入兜底", () => {
  assert.ok(compareSemver("7.10.0", "7.9.9") > 0);
  assert.equal(compareSemver("7.19.0", "7.19.0"), 0);
  assert.ok(compareSemver("bad", "1.0.0") < 0);
  assert.ok(compareSemver("1.0.0", "bad") > 0);
  assert.equal(compareSemver("bad", "bad"), 0);

  const sections = [sec("7.19.0"), sec("7.18.0"), sec("7.17.0"), sec("7.16.7")];
  assert.deepEqual(selectUpgradeSections(sections, "7.16.7", "7.19.0").map((s) => s.version), [
    "7.19.0",
    "7.18.0",
    "7.17.0",
  ]);
  assert.deepEqual(selectUpgradeSections(sections, "", "7.19.0").map((s) => s.version), ["7.19.0"]);
  assert.deepEqual(selectUpgradeSections(sections, "garbage", "7.19.0").map((s) => s.version), ["7.19.0"]);
  assert.deepEqual(selectUpgradeSections(sections, "7.19.0", "7.19.0").map((s) => s.version), ["7.19.0"]);
  assert.deepEqual(selectUpgradeSections(sections, "7.0.0", "9.9.9"), []);
});

test("decideReleaseNotesAutoShow：整张真值表", () => {
  const sections = [sec("7.19.0"), sec("7.18.0"), sec("7.17.0"), sec("7.16.7")];
  const cur = "7.19.0";
  // 首次安装
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: null, legacyDataPresent: false, sections }), {
    show: false,
    versions: [],
    markSeen: cur,
  });
  // 普通升级
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: "7.18.0", legacyDataPresent: false, sections }), {
    show: true,
    versions: ["7.19.0"],
    markSeen: cur,
  });
  // 跨多版本升级
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: "7.16.7", legacyDataPresent: false, sections }), {
    show: true,
    versions: ["7.19.0", "7.18.0", "7.17.0"],
    markSeen: cur,
  });
  // 首版功能上线（无 seen + 旧数据）
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: null, legacyDataPresent: true, sections }), {
    show: true,
    versions: ["7.19.0"],
    markSeen: cur,
  });
  // 降级：不弹且不覆盖旧见值
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: "7.20.0", legacyDataPresent: true, sections }), {
    show: false,
    versions: [],
    markSeen: null,
  });
  // 同版本再次启动：不弹不改写
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: cur, legacyDataPresent: true, sections }), {
    show: false,
    versions: [],
    markSeen: null,
  });
  // 当前版本无对应节
  for (const storedSeen of [null, "7.18.0"]) {
    assert.deepEqual(
      decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen, legacyDataPresent: true, sections: [sec("7.18.0")] }),
      { show: false, versions: [], markSeen: cur },
    );
  }
  // 非法 storedSeen 视作 null
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: "oops", legacyDataPresent: false, sections }), {
    show: false,
    versions: [],
    markSeen: cur,
  });
  assert.deepEqual(decideReleaseNotesAutoShow({ currentVersion: cur, storedSeen: "oops", legacyDataPresent: true, sections }), {
    show: true,
    versions: ["7.19.0"],
    markSeen: cur,
  });
});

test("parseReleaseNotes 与 scripts/updater-manifest.mjs::notesForRelease 一致", () => {
  const sections = parseReleaseNotes(CHANGELOG);
  // 2026-12-16：CHANGELOG 分卷压缩（`npm run changelog:compress`，默认 `--keep 12`）后，
  // 全文版本节**保证保留 12 个**，更早的整节只留摘要行（`parseReleaseNotes` 按设计不把
  // 「历史版本摘要」当节）。原先写死的 `>= 15` 是压缩前的存量下限，压缩后恒假 —— 判据失去
  // 信息量（这不是放宽阈值，是换参照物）：下限改与压缩契约同源的 12，并补反例自证，
  // 确保这条下限仍然拦得住「解析器空转」。
  const FULL_SECTION_FLOOR = 12;
  assert.ok(
    sections.length >= FULL_SECTION_FLOOR,
    `全文版本节只有 ${sections.length} 个（压缩契约保证 ≥ ${FULL_SECTION_FLOOR}）`,
  );
  assert.equal(parseReleaseNotes("").length, 0, "反例自证：解析器读空必须为 0（下限不是空转）");
  for (const { version, body } of sections) {
    assert.equal(body, notesForRelease(CHANGELOG, version), `${version} 单节不一致`);
  }
  // 分卷后始终用最近三个完整版本验证聚合，第四个版本必须被排除。
  const from = sections[3].version;
  const to = sections[0].version;
  const range = selectUpgradeSections(sections, from, to);
  assert.deepEqual(range, sections.slice(0, 3));
  const joined = range.map((s) => s.body).filter(Boolean).join("\n\n");
  assert.equal(joined, notesForRelease(CHANGELOG, to, from));
  const last = sections[sections.length - 1];
  assert.ok(!last.body.includes("历史版本摘要"), "最后一节吸入了历史摘要");
});

test("pickReleaseNotes：中文用中文；英文优先英文，缺节逐节回退中文；版本并集降序", () => {
  const zh = [sec("7.19.0", "2026-12-15", "中文7.19"), sec("7.18.0", "2026-12-11", "中文7.18")];
  const en = [sec("7.19.0", "2026-12-15", "EN 7.19"), sec("7.17.0", "2026-12-10", "EN 7.17")];
  assert.deepEqual(pickReleaseNotes(zh, en, "zh-CN").map((s) => [s.version, s.body]), [
    ["7.19.0", "中文7.19"],
    ["7.18.0", "中文7.18"],
    ["7.17.0", "EN 7.17"],
  ]);
  assert.deepEqual(pickReleaseNotes(zh, en, "en-US").map((s) => [s.version, s.body]), [
    ["7.19.0", "EN 7.19"],
    ["7.18.0", "中文7.18"],
    ["7.17.0", "EN 7.17"],
  ]);
});

test("canShowReleaseNotesNow：任一会阻塞的条件都返回 false", () => {
  const base = {
    crash: false,
    mismatch: false,
    stall: false,
    deviceAuthPending: false,
    sharePending: false,
    dialogOpen: false,
    visible: true,
    focused: true,
  };
  assert.equal(canShowReleaseNotesNow(base), true);
  for (const key of Object.keys(base)) {
    const mod = { ...base, [key]: key === "visible" || key === "focused" ? false : true };
    assert.equal(canShowReleaseNotesNow(mod), key === "visible" || key === "focused" ? false : false, key);
  }
});

function memoryStorage(initial: Record<string, string> = {}) {
  const map = new Map(Object.entries(initial));
  return {
    map,
    storage: createSafeStorage({
      getItem: (k) => map.get(k) ?? null,
      setItem: (k, v) => {
        map.set(k, v);
      },
      removeItem: (k) => {
        map.delete(k);
      },
    }),
  };
}

test("releaseNotesStorage：seen 读写校验 + 旧键探测 fail-safe", () => {
  const { map, storage } = memoryStorage();
  assert.equal(readSeenVersion(storage), null);
  assert.equal(writeSeenVersion(storage, "bad"), false);
  assert.equal(map.has(RELEASE_NOTES_SEEN_KEY), false);
  assert.equal(writeSeenVersion(storage, "7.19.0"), true);
  assert.equal(readSeenVersion(storage), "7.19.0");
  map.set(RELEASE_NOTES_SEEN_KEY, "not-semver");
  assert.equal(readSeenVersion(storage), null);

  for (const key of LEGACY_APP_DATA_KEYS) {
    const { storage: s } = memoryStorage({ [key]: "1" });
    assert.equal(hasLegacyAppData(s), true, key);
  }
  assert.equal(hasLegacyAppData(memoryStorage().storage), false);
  const throwing = {
    get() {
      throw new Error("boom");
    },
    set() {
      throw new Error("boom");
    },
    remove() {
      throw new Error("boom");
    },
  };
  assert.equal(hasLegacyAppData(throwing), false);
  assert.equal(readSeenVersion(throwing), null);
});

test("resolveReleaseNotesStartup：轻量启动判定（不加载正文）", () => {
  // @ts-ignore 追加导出
  assert.equal(resolveReleaseNotesStartup({ currentVersion: "7.19.0", storedSeen: "7.19.0", legacyDataPresent: true }).action, "none");
  assert.equal(resolveReleaseNotesStartup({ currentVersion: "7.19.0", storedSeen: "7.20.0", legacyDataPresent: true }).action, "none");
  assert.equal(resolveReleaseNotesStartup({ currentVersion: "7.19.0", storedSeen: null, legacyDataPresent: false }).action, "mark-seen");
  assert.equal(resolveReleaseNotesStartup({ currentVersion: "7.19.0", storedSeen: null, legacyDataPresent: true }).action, "inspect");
  assert.equal(resolveReleaseNotesStartup({ currentVersion: "7.19.0", storedSeen: "7.18.0", legacyDataPresent: false }).action, "inspect");
});

test("seenOnReleaseNotesClose：仅用户主动关闭写 seen；抢占/失焦不写", () => {
  assert.equal(seenOnReleaseNotesClose("user", "7.19.0"), "7.19.0");
  assert.equal(seenOnReleaseNotesClose("preempted", "7.19.0"), null);
  assert.equal(seenOnReleaseNotesClose("user", "bad"), null);
});

test("英文源结构校验：每个节合法；当前 package 版本存在英文节", () => {
  const enSections = parseReleaseNotes(EN_CHANGELOG);
  assert.ok(enSections.length >= 1);
  for (const s of enSections) {
    assert.match(s.version, /^\d+\.\d+\.\d+$/, `非法版本 ${s.version}`);
    assert.match(s.date, /^\d{4}-\d{2}-\d{2}$/, `非法日期 ${s.version}`);
    assert.ok(s.body.trim().length > 0, `${s.version} 英文正文为空`);
  }
  const pkg = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")) as { version: string };
  const zhSections = parseReleaseNotes(CHANGELOG);
  if (zhSections.some((s) => s.version === pkg.version)) {
    assert.ok(
      enSections.some((s) => s.version === pkg.version),
      `releaseNotesEn.ts 缺少当前版本 ${pkg.version} 的英文节（发版时请与 CHANGELOG.md 同步新增）`,
    );
  }
});

/**
 * 2026-12-17 用户反馈：更新说明弹窗切换历史版本时高度会随正文长短跳动。
 * 契约：桌面端根节点定高（不随内容变）；页签/版本信息固定，只有正文区滚动；切版本回顶；
 * 桌面不再重复叠一层 scroll-inset（BaseModal 的滚动区已经提供 16px 内缩，双份会让内容比标题缩进多 16px）。
 */
test("ReleaseNotesDialog：定高窗口 + 正文独立滚动 + 切版本回顶（反例自证）", () => {
  const src = readFileSync(join(ROOT, "src", "components", "ReleaseNotesDialog.vue"), "utf8");
  const problems = (s: string) => {
    const out: string[] = [];
    if (!s.includes("h-[min(360px,calc(100vh-240px))]")) out.push("桌面端缺少定高根 —— 高度会随正文长度跳动");
    if (!s.includes('<OverlayScroll ref="bodyScroll" class="min-h-0 flex-1">')) out.push("正文缺少独立滚动区（溢出时滚不了）");
    if (!/pickVersion[\s\S]{0,260}scrollToTop\(\)/.test(s)) out.push("切换版本没有回到正文顶部");
    if (!s.includes("touch-pan-y overflow-y-auto") || !s.includes("mobileScroll.value.scrollTop = 0")) out.push("移动端正文必须能原生纵向滚动并回顶");
    if (!s.includes('class="flex shrink-0 gap-1.5"') || !s.includes("app.isMobile ? 'overflow-x-auto' : 'flex-wrap'")) out.push("页签行没有 shrink-0（会被长正文挤出固定头）");
    if (!/app\.isMobile[\s\S]{0,120}px-\[var\(--gosslan-scroll-inset\)\]/.test(s)) out.push("移动端根节点缺水平内边距");
    if (/class="flex min-h-0 flex-col gap-3 px-\[var\(--gosslan-scroll-inset\)\]"/.test(s)) {
      out.push("桌面端重复叠了 scroll-inset 内边距（BaseModal 已提供）");
    }
    if (/v-if="app\.isMobile"[\s\S]{0,180}<PrimaryBtn/.test(s)) {
      out.push("移动端关闭按钮又写回了默认插槽（整页 BaseModal 现在会渲染 #footer，会重复）");
    }
    return out;
  };
  assert.deepEqual(problems(src), []);
  assert.ok(problems(src.replace("touch-pan-y overflow-y-auto", "")).length > 0, "移动端去掉滚动容器必须红");

  // 反例自证：去掉定高 / 摘掉正文滚动区 / 去掉回顶，都必须红。
  assert.ok(problems(src.replace("h-[min(360px,calc(100vh-240px))]", "")).length > 0, "去定高必须红");
  assert.ok(
    problems(src.replace('<OverlayScroll ref="bodyScroll" class="min-h-0 flex-1">', "<div>")).length > 0,
    "摘掉正文滚动区必须红",
  );
  assert.ok(problems(src.replace("void nextTick(() => bodyScroll.value?.scrollToTop());", "")).length > 0, "去掉回顶必须红");
  assert.ok(
    problems(src.replace('    <template #footer>', '      <div v-if="app.isMobile"><PrimaryBtn>close</PrimaryBtn></div>\n    </template>\n    <template #footer>')).length > 0,
    "移动端重复按钮必须红",
  );
});
