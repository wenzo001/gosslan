/**
 * 升级说明（Release Notes）纯逻辑：Changelog 解析、版本区间选择、首次自动弹出决策、语言选择。
 *
 * 不依赖 DOM / localStorage / `?raw`，可被 `node --test` 直接导入。
 * 解析规则与 scripts/updater-manifest.mjs 的 parseSections / notesForRelease 对齐：
 * 只认 `^## [x.y.z] - YYYY-MM-DD`，任何 `^## ` 结束上一节，同名版本只取第一份。
 */

export interface ReleaseNoteSection {
  version: string;
  date: string;
  body: string;
}

export interface ReleaseNotesDecisionInput {
  currentVersion: string;
  /** 读取失败/非法都传 null */
  storedSeen: string | null;
  /** 仅首版无 seen 时用于判断“老用户” */
  legacyDataPresent: boolean;
  sections: ReleaseNoteSection[];
}

export interface ReleaseNotesDecision {
  show: boolean;
  /** 需要展示的版本（新→旧）；show=false 时为空 */
  versions: string[];
  /** 立即写入 seen 的值（弹窗实际打开后写）；null = 不写 */
  markSeen: string | null;
}

const SECTION_HEADER = /^## \[(\d+\.\d+\.\d+)\] - (\d{4}-\d{2}-\d{2})\s*$/;
const SEMVER = /^\d+\.\d+\.\d+$/;

export function isValidSemver(v: unknown): v is string {
  return typeof v === "string" && SEMVER.test(v);
}

export function parseReleaseNotes(changelog: string): ReleaseNoteSection[] {
  const raw: ReleaseNoteSection[] = [];
  let cur: { version: string; date: string; body: string[] } | null = null;
  const flush = () => {
    if (!cur) return;
    raw.push({ version: cur.version, date: cur.date, body: cur.body.join("\n").trim() });
    cur = null;
  };
  for (const line of String(changelog ?? "").split("\n")) {
    const m = line.match(SECTION_HEADER);
    if (m) {
      flush();
      cur = { version: m[1], date: m[2], body: [] };
      continue;
    }
    // 任何二级标题都结束上一节（例如文件尾部的「历史版本摘要」），
    // 否则最后一节的正文会把摘要整段吸进去。
    if (/^## /.test(line)) {
      flush();
      continue;
    }
    if (cur) cur.body.push(line);
  }
  flush();
  const seen = new Set<string>();
  return raw.filter((s) => (seen.has(s.version) ? false : (seen.add(s.version), true)));
}

/** 数字比较 x.y.z；非法输入视为最小，两边都非法按字符串兜底。 */
export function compareSemver(a: string, b: string): number {
  const sa = String(a ?? "");
  const sb = String(b ?? "");
  const va = isValidSemver(sa);
  const vb = isValidSemver(sb);
  if (va && vb) {
    const pa = sa.split(".").map(Number);
    const pb = sb.split(".").map(Number);
    for (let i = 0; i < 3; i++) {
      if (pa[i] !== pb[i]) return pa[i] - pb[i];
    }
    return 0;
  }
  if (va) return 1;
  if (vb) return -1;
  return sa < sb ? -1 : sa > sb ? 1 : 0;
}

/**
 * 返回 from < v <= to 的节，按版本从新到旧，同名去重。
 * to 不在节里返回 []；from 为空/非法时只返回 to 那一节（对齐 notesForRelease 的退回行为）。
 */
export function selectUpgradeSections(
  sections: ReleaseNoteSection[],
  fromVersion: string | null | undefined,
  toVersion: string,
): ReleaseNoteSection[] {
  const target = sections.find((s) => s.version === toVersion);
  if (!target) return [];
  const from = String(fromVersion ?? "").trim().replace(/^v/, "");
  if (!from || !isValidSemver(from)) return [target];
  const seen = new Set<string>();
  const picked = sections
    .filter((s) => compareSemver(s.version, from) > 0 && compareSemver(s.version, toVersion) <= 0)
    .sort((a, b) => compareSemver(b.version, a.version))
    .filter((s) => (seen.has(s.version) ? false : (seen.add(s.version), true)));
  return picked.length ? picked : [target];
}

export function decideReleaseNotesAutoShow(input: ReleaseNotesDecisionInput): ReleaseNotesDecision {
  const current = String(input.currentVersion ?? "")
    .trim()
    .replace(/^v/, "");
  const seen = isValidSemver(input.storedSeen) ? input.storedSeen : null;
  if (seen && isValidSemver(current)) {
    const cmp = compareSemver(seen, current);
    // 降级：不弹、不覆盖旧见值（避免下次升回又弹）；同版本：不弹、不改写。
    if (cmp >= 0) return { show: false, versions: [], markSeen: null };
  }
  const hasCurrent = isValidSemver(current) && input.sections.some((s) => s.version === current);
  if (!hasCurrent) {
    // dev / Unreleased：不弹；写 seen=current 防止每次启动重试。
    return { show: false, versions: [], markSeen: isValidSemver(current) ? current : null };
  }
  if (seen) {
    const versions = selectUpgradeSections(input.sections, seen, current).map((s) => s.version);
    return { show: versions.length > 0, versions, markSeen: current };
  }
  if (input.legacyDataPresent) {
    // 首版功能上线（此前没有 seen 键）：检测到旧本地数据即视为升级。
    const versions = selectUpgradeSections(input.sections, null, current).map((s) => s.version);
    return { show: versions.length > 0, versions, markSeen: current };
  }
  return { show: false, versions: [], markSeen: current };
}

function dedupeSections(sections: ReleaseNoteSection[]): ReleaseNoteSection[] {
  const seen = new Set<string>();
  return sections.filter((s) => (seen.has(s.version) ? false : (seen.add(s.version), true)));
}

/**
 * 按界面语言选节：zh-CN 用中文节；en-US 同版本优先英文节，缺英文节逐节回退中文节。
 * 版本列表取中英并集，按 semver 降序。
 */
export function pickReleaseNotes(
  sectionsZh: ReleaseNoteSection[],
  sectionsEn: ReleaseNoteSection[],
  locale: "zh-CN" | "en-US",
): ReleaseNoteSection[] {
  const zh = dedupeSections(sectionsZh);
  const en = dedupeSections(sectionsEn);
  const zhMap = new Map(zh.map((s) => [s.version, s]));
  const enMap = new Map(en.map((s) => [s.version, s]));
  const versions = Array.from(new Set([...zh.map((s) => s.version), ...en.map((s) => s.version)]));
  const out: ReleaseNoteSection[] = [];
  for (const version of versions) {
    const z = zhMap.get(version);
    const e = enMap.get(version);
    const pick = locale === "en-US" ? e ?? z : z ?? e;
    if (pick) out.push(pick);
  }
  return out.sort((a, b) => compareSemver(b.version, a.version));
}

export interface ReleaseNotesStartupInput {
  currentVersion: string;
  storedSeen: string | null;
  legacyDataPresent: boolean;
}

export type ReleaseNotesStartupAction = "none" | "mark-seen" | "inspect";

/**
 * 启动阶段的轻量判定（不加载 CHANGELOG / 英文正文）：
 * - none：同版本/降级/非法版本 ⇒ 什么都不做；
 * - mark-seen：全新安装（无 seen 且无旧数据）⇒ 直接写 seen=current；
 * - inspect：存在升级候选（旧 seen < current，或无 seen 且有旧数据）⇒ 才动态加载正文解析并决策。
 */
export function resolveReleaseNotesStartup(input: ReleaseNotesStartupInput): {
  action: ReleaseNotesStartupAction;
  markSeen?: string;
} {
  const current = String(input.currentVersion ?? "")
    .trim()
    .replace(/^v/, "");
  if (!isValidSemver(current)) return { action: "none" };
  const seen = isValidSemver(input.storedSeen) ? input.storedSeen : null;
  if (seen) {
    return compareSemver(seen, current) < 0 ? { action: "inspect" } : { action: "none" };
  }
  if (input.legacyDataPresent) return { action: "inspect" };
  return { action: "mark-seen", markSeen: current };
}

export type ReleaseNotesCloseReason = "user" | "preempted";

/** seen 只在用户主动关闭（按钮/Esc/遮罩/返回键）后写入；被抢占/失焦/系统关闭不写。 */
export function seenOnReleaseNotesClose(reason: ReleaseNotesCloseReason, currentVersion: string): string | null {
  return reason === "user" && isValidSemver(currentVersion) ? currentVersion : null;
}

export interface ReleaseNotesBlockers {
  crash: boolean;
  mismatch: boolean;
  stall: boolean;
  deviceAuthPending: boolean;
  sharePending: boolean;
  dialogOpen: boolean;
  visible: boolean;
  focused: boolean;
}

/** 自动弹升级说明前的阻塞判定：任一阻塞存在都不弹、不标 seen。 */
export function canShowReleaseNotesNow(b: ReleaseNotesBlockers): boolean {
  return (
    !b.crash &&
    !b.mismatch &&
    !b.stall &&
    !b.deviceAuthPending &&
    !b.sharePending &&
    !b.dialogOpen &&
    b.visible &&
    b.focused
  );
}
