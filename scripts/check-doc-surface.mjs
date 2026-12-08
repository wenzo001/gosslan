#!/usr/bin/env node
/**
 * 文档面守卫（dead-surface ratchet，2026-12-08 清理后新增）。
 *
 * ## 它守什么
 *
 * 清理把时点文档、归档、审计作业纸、设计画板与业务笔记全部删除，只留下 29 份 docs md +
 * 7 份根级 agent/门面文档。**本脚本是那次清理的"不会再长回来"的证明**：
 *
 *   1. **docs 白名单**：`docs/**` 下的每一份 `.md` 必须出现在 `ALLOWED_DOCS` 里；
 *      新增文档必须先改这里并说明它属于哪一类（ADR / 可执行规范 / 验收契约 / 门面）。
 *   2. **日期命名禁令**：任何被跟踪的 `.md` 文件名带 `YYYY-MM-DD` 即红 ——
 *      时点笔记的"家"是 AOCI 条目与 CHANGELOG，不是又一个日期文件。
 *   3. **AOCI 悬空引用**：`aoci.code.txt` 里每个 `code:<path>` 关系目标必须真实存在；
 *      删除文件却不维护索引，会在这一条上立刻红。
 *
 * ## 自证（反例驱动，不是空转）
 *
 * `--self-test` 会把三条判据各自注入一个合成违规，断言它们**真的被判红**；
 * 任何一条没被检出就以非零退出。没有这一步，本脚本在扫描面为空时会静默通过 ——
 * 那正是 AGENTS.md 判为缺陷的"判据空转"。
 *
 * ## 用法
 *
 *     node scripts/check-doc-surface.mjs             # 正式判定
 *     node scripts/check-doc-surface.mjs --self-test # 反例自证（CI 也跑）
 */

import { execSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const ROOT = path.resolve(process.cwd());

/** 允许存在的 docs md（相对仓库根）。新增一篇就得在这里加一行并写清类别。 */
export const ALLOWED_DOCS = new Set([
  // 可执行规范
  "docs/protocol-invariants.md",
  "docs/design-guidelines.md",
  "docs/COMPACT-STANDARD.md",
  "docs/VERSIONING.md",
  "docs/migration-ledger.md",
  // 验收契约
  "docs/acceptance/1.0-release.md",
  "docs/acceptance/stability-smoke-matrix.md",
  "docs/acceptance/closedloop-matrix.md",
  // 可执行规范（续）：design-language 是密度/对比/动效/控件的可机读判据来源，
  // 被 style.css、color.ts、designGuards.test.ts、check-scroll-contrast.mjs 等直接引用
  "docs/design-language/README.md",
  "docs/design-language/ambient-motion.md",
  "docs/design-language/controls.md",
  "docs/design-language/density-and-scroll.md",
  "docs/design-language/liquid-glass.md",
  "docs/design-language/motion-system.md",
  "docs/design-language/sources.md",
  "docs/design-language/theme-contrast.md",
  "docs/design-language/ux-criteria.md",
  // 架构说明（仍在实现中被引用）
  "docs/architecture/routing-and-navigation.md",
  "docs/architecture/open-source-replacement-matrix.md",
  "docs/architecture/system-share-target-design.md",
  // 即时接入契约（外部应用靠它实现）
  "docs/external-integration-guide.md",
  "docs/external-auth-integration-contract.md",
]);

/** 根级门面 / agent 文档。 */
export const ALLOWED_ROOT_MD = new Set([
  "AGENTS.md",
  "AI_RULES.md",
  "AI_PROJECT_HANDOFF.md",
  "CONTEXT.md",
  "CHANGELOG.md",
  "README.md",
  "README.zh-CN.md",
]);

/** ADR 只认编号命名（`docs/adr/NNNN-*.md`）。 */
export const ADR_RE = /^docs\/adr\/\d{4}-[a-z0-9-]+\.md$/;

/** 时点笔记禁令：任何被跟踪 md 都不许用日期命名。ADR 用编号，不用日期。 */
export const DATED_RE = /(^|\/)[^/]*\d{4}-\d{2}-\d{2}[^/]*\.md$/;

const tracked = () =>
  execSync("git ls-files", { encoding: "utf8" }).split("\n").filter(Boolean);

/** 判据 1：docs 白名单。 */
export function checkDocsAllowlist(files) {
  const bad = files.filter(
    (f) =>
      f.endsWith(".md") &&
      ((f.startsWith("docs/") && !ALLOWED_DOCS.has(f) && !ADR_RE.test(f)) ||
        (!f.includes("/") && !ALLOWED_ROOT_MD.has(f))),
  );
  return bad.map(
    (f) =>
      `${f} —— 不在白名单。文档只留四类（ADR / 可执行规范 / 验收契约 / 门面）；` +
      `时点结论写进 AOCI 条目或 CHANGELOG，不要新增文档。`,
  );
}

/** 判据 2：日期命名禁令。 */
export function checkDatedNames(files) {
  return files.filter((f) => DATED_RE.test(f)).map(
    (f) => `${f} —— 文件名带 YYYY-MM-DD。时点文档不许回长；结论进 AOCI / CHANGELOG。`,
  );
}

/** 判据 3：AOCI 悬空引用。 */
export function checkAociDangling(corpus) {
  const problems = [];
  const re = /\bcode:([^\s,|]+)/g;
  const seen = new Set();
  for (const m of corpus.matchAll(re)) {
    const rel = m[1].replace(/\\/g, "/");
    if (seen.has(rel)) continue;
    seen.add(rel);
    if (rel.startsWith("aoci.") || rel.startsWith(".aoci/")) continue;
    if (!fs.existsSync(path.join(ROOT, rel))) {
      problems.push(`aoci.code.txt 引用了不存在的文件：code:${rel} —— 删文件必须同批维护索引`);
    }
  }
  return problems;
}

function run() {
  const files = tracked();
  const aoci = fs.existsSync(path.join(ROOT, "aoci.code.txt"))
    ? fs.readFileSync(path.join(ROOT, "aoci.code.txt"), "utf8")
    : "";
  const problems = [
    ...checkDocsAllowlist(files),
    ...checkDatedNames(files),
    ...checkAociDangling(aoci),
  ];
  const docsCount = files.filter((f) => f === "docs/*.md" || (f.startsWith("docs/") && f.endsWith(".md"))).length;
  console.log(
    `· 文档面：docs md ${docsCount} 份（白名单 ${ALLOWED_DOCS.size} + ADR）+ 根级 ${ALLOWED_ROOT_MD.size} 份；` +
      `AOCI 关系目标 ${(aoci.match(/code:/g) ?? []).length} 处`,
  );
  if (problems.length) {
    console.error(`\n✗ 文档面守卫失败 ${problems.length} 处：`);
    for (const p of problems) console.error(`  · ${p}`);
    process.exit(1);
  }
  console.log("✓ 文档面守卫：白名单内、无日期命名、AOCI 无悬空引用");
}

function selfTest() {
  const failures = [];
  const expectFail = (name, got, wantCount = 1) => {
    if (got.length < wantCount) failures.push(`${name}：期望至少 ${wantCount} 条违规，实得 ${got.length}`);
    else console.log(`  ✓ 反例被检出：${name} → ${got[0]}`);
  };
  expectFail("白名单外的 docs 文档", checkDocsAllowlist(["docs/notes/new-idea.md"]));
  expectFail("白名单外的根级文档", checkDocsAllowlist(["ROADMAP.md"]));
  expectFail("日期命名的文档", checkDatedNames(["docs/notes/x-2026-12-08.md"]));
  expectFail("AOCI 悬空引用", checkAociDangling("x.rs[AB1T]: F:x | R:code:src/does/not/exist.rs | A:x | S:-"));
  // 正例：白名单内、ADR、无日期、存在的目标都不能被误判
  const okDocs = checkDocsAllowlist([...ALLOWED_DOCS, ...ALLOWED_ROOT_MD, "docs/adr/0099-some-decision.md"]);
  if (okDocs.length) failures.push(`白名单正例被误判：${okDocs[0]}`);
  const okAoci = checkAociDangling("x.rs[AB1T]: F:x | R:code:src/App.vue | A:x | S:-");
  if (okAoci.length) failures.push(`AOCI 正例被误判：${okAoci[0]}`);
  if (failures.length) {
    console.error(`\n✗ 自证失败 ${failures.length} 条：`);
    for (const f of failures) console.error(`  · ${f}`);
    process.exit(1);
  }
  console.log("✓ 自证通过：三条判据都能真的判红，且不误伤白名单/ADR/真实目标");
}

if (process.argv.includes("--self-test")) selfTest();
else run();
