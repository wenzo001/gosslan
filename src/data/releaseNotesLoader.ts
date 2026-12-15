/**
 * 升级说明正文延迟加载器：只有确认需要展示（升级候选且未被阻塞）时才加载
 * CHANGELOG 原文与英文正文，避免 108KB 正文进入首屏依赖图。
 */
export async function loadReleaseNotesData(): Promise<{ CHANGELOG_RAW: string; EN_CHANGELOG: string }> {
  const [{ CHANGELOG_RAW }, { EN_CHANGELOG }] = await Promise.all([
    import("./releaseNotesSource"),
    import("./releaseNotesEn"),
  ]);
  return { CHANGELOG_RAW, EN_CHANGELOG };
}
