/**
 * 设置分区的**纯数据清单**（批次 1B）。
 *
 * 这里只放 key / 文案键 / 分组 / 别名 / 容器映射，**不 import 任何 Vue 组件**。
 * 两个外壳（SettingsPanel / SettingsWindow）保留自己的组件渲染映射，消费本文件的数据。
 *
 * 三份键集本来就不等价，不能合并成一份：
 *  · 移动端有 `chatStyle` 与单数 `notification`；
 *  · 独立设置窗口路由有复数 `notifications`（`chatStyle` 2026-11-07 起也进了桌面路由）；
 *  · 桌面左栏 10 个分区（与移动端同名同序，原 4 容器的归并层已退役）。
 * 任何“看起来可以合并”的改动都必须先过 `settingsStructure.test.ts` 的深链矩阵。
 */

export type MobileSectionKey =
  | "profile"
  | "general"
  | "appearance"
  | "chatStyle"
  | "notification"
  | "network"
  | "storageFiles"
  | "integrations"
  | "about"
  | "reset";

export type RouteSectionKey =
  | "profile"
  | "general"
  | "notifications"
  | "appearance"
  | "chatStyle"
  | "network"
  | "files"
  | "storage"
  | "storageFiles"
  | "security"
  | "integrations"
  | "about"
  | "reset";

export type DesktopIconKey =
  | "user"
  | "sliders"
  | "palette"
  | "bubble"
  | "bell"
  | "wifi"
  | "storage"
  | "link"
  | "info"
  | "rotate";

/** 移动端二级页：key、标题键、所属分组、图标（按界面顺序）。 */
export const MOBILE_SECTIONS = [
  { key: "profile", titleKey: "settings.item.profile", group: "account", iconKey: "user" },
  { key: "general", titleKey: "settings.item.general", group: "preferences", iconKey: "sliders" },
  { key: "appearance", titleKey: "settings.item.appearance", group: "preferences", iconKey: "palette" },
  { key: "chatStyle", titleKey: "settings.item.chatStyle", group: "preferences", iconKey: "bubble" },
  { key: "notification", titleKey: "settings.item.notification", group: "preferences", iconKey: "bell" },
  { key: "network", titleKey: "settings.item.network", group: "networkData", iconKey: "wifi" },
  { key: "storageFiles", titleKey: "settings.item.storageFiles", group: "networkData", iconKey: "storage" },
  { key: "integrations", titleKey: "settings.item.integrations", group: "extensionsAbout", iconKey: "link" },
  { key: "about", titleKey: "settings.item.about", group: "extensionsAbout", iconKey: "info" },
  { key: "reset", titleKey: "settings.item.reset", group: "networkData", iconKey: "rotate" },
] as const satisfies readonly {
  key: MobileSectionKey;
  titleKey: string;
  group: string;
  iconKey: DesktopIconKey;
}[];

/** key → 条目文案键；由 MOBILE_SECTIONS 现推，不手抄第二份。 */
export const MOBILE_TITLE_BY_KEY: Record<MobileSectionKey, string> = Object.fromEntries(
  MOBILE_SECTIONS.map((s) => [s.key, s.titleKey]),
) as Record<MobileSectionKey, string>;

/**
 * 移动端一级列表：组顺序与组内条目顺序就是界面顺序。
 *
 * 2026-12-16 按 Apple HIG 重排（用户同意调整信息架构）：
 *  - 个人资料拆成顶部独立账号行（对应 iOS「设置」顶部的 Apple 账户行），不再埋在分组里；
 *  - 原「网络 / 文件与存储 / 第三方接入 / 关于」单条分组标题与条目同名（网络→网络），
 *    属于重复标签；合并成三个有实质内容的组：偏好设置 / 网络与数据 / 扩展与关于。
 */
export const MOBILE_GROUPS = [
  {
    key: "preferences",
    titleKey: "settings.group.preferences",
    items: ["general", "appearance", "chatStyle", "notification"],
  },
  {
    key: "networkData",
    titleKey: "settings.group.networkData",
    items: ["network", "storageFiles", "reset"],
  },
  {
    key: "extensionsAbout",
    titleKey: "settings.group.extensionsAbout",
    items: ["integrations", "about"],
  },
] as const satisfies readonly {
  key: string;
  titleKey: string;
  items: readonly MobileSectionKey[];
}[];

/** 移动端旧深链键 → 新二级页。 */
export const MOBILE_ALIASES = {
  storage: "storageFiles",
  files: "storageFiles",
  security: "about",
} as const satisfies Record<string, MobileSectionKey>;

/**
 * 跨端兼容表（双向，唯一数据源）。
 *
 * 两端分区集合本来就不等价：桌面路由有复数 `notifications`，移动端只有单数
 * `notification`；移动端有 `chatStyle`，桌面把它放在 `general` 容器里。
 * 这里只表达「在某端不存在时，另一端从哪里能看懂地接住」，不强行合并两端的
 * 功能集合，也不改变任何一端的界面结构。
 */
export const DESKTOP_ONLY_SECTIONS = {
  /** 桌面路由键 → 移动端落点 */
  notifications: "notification",
} as const satisfies Record<string, MobileSectionKey>;

export const MOBILE_ONLY_SECTIONS = {
  /** 移动端分区键 → 桌面路由键（chatStyle 2026-11-07 起已是桌面共用路由，不再走兼容表） */
  notification: "notifications",
} as const satisfies Record<string, RouteSectionKey>;

/** 未知/不存在分区的统一回落点：两端共有且一定存在。 */
export const DEFAULT_MOBILE_SECTION: MobileSectionKey = "general";
export const DEFAULT_DESKTOP_ROUTE: RouteSectionKey = "general";

/** 桌面路由键 → 落点文案键（toast 用，按分区条目名而不是容器名，落点更具体）。 */
export const DESKTOP_ROUTE_TITLE_BY_KEY: Record<RouteSectionKey, string> = {
  profile: "settings.item.profile",
  general: "settings.item.general",
  notifications: "settings.item.notification",
  appearance: "settings.item.appearance",
  chatStyle: "settings.item.chatStyle",
  network: "settings.item.network",
  files: "settings.item.storageFiles",
  storage: "settings.item.storageFiles",
  storageFiles: "settings.item.storageFiles",
  security: "settings.item.about",
  integrations: "settings.item.integrations",
  about: "settings.item.about",
  reset: "settings.item.reset",
};

/** 一次分区解析的结果：`key` 一定是目标端真实存在的分区，调用方不需要再判空。 */
export type SectionResolution<K extends string> = {
  key: K;
  /** 原键直接命中目标端清单。 */
  known: boolean;
  /** 经过旧别名或跨端兼容表命中。 */
  aliased: boolean;
  /** 原键无法识别，已回落到默认分区。 */
  fallback: boolean;
};

function hasMobileSection(key: string): key is MobileSectionKey {
  return (MOBILE_SECTIONS as readonly { key: string }[]).some((s) => s.key === key);
}

/** 移动端分区解析：旧别名 → 跨端兼容 → 默认分区，永远返回可渲染的 key。 */
export function resolveMobileSectionKey(raw: string): SectionResolution<MobileSectionKey> {
  const key = raw ?? "";
  if (hasMobileSection(key)) {
    return { key, known: true, aliased: false, fallback: false };
  }
  const mapped =
    (MOBILE_ALIASES as Record<string, string>)[key] ??
    (DESKTOP_ONLY_SECTIONS as Record<string, string>)[key];
  if (mapped && hasMobileSection(mapped)) {
    return { key: mapped, known: false, aliased: true, fallback: false };
  }
  return { key: DEFAULT_MOBILE_SECTION, known: false, aliased: false, fallback: true };
}

/** 桌面路由键解析：跨端兼容 → 默认路由，永远返回 4 容器里的合法路由键。 */
export function resolveDesktopRouteKey(raw: string): SectionResolution<RouteSectionKey> {
  const key = raw ?? "";
  if ((ROUTE_SECTIONS as readonly string[]).includes(key)) {
    return { key: key as RouteSectionKey, known: true, aliased: false, fallback: false };
  }
  const mapped = (MOBILE_ONLY_SECTIONS as Record<string, RouteSectionKey>)[key];
  if (mapped) {
    return { key: mapped, known: false, aliased: true, fallback: false };
  }
  return { key: DEFAULT_DESKTOP_ROUTE, known: false, aliased: false, fallback: true };
}

/** 独立设置窗口的有效路由键（顺序与旧实现一致；`chatStyle` 2026-11-07 从移动端专属提升为共用）。 */
export const ROUTE_SECTIONS = [
  "profile",
  "general",
  "notifications",
  "appearance",
  "chatStyle",
  "network",
  "files",
  "storage",
  "storageFiles",
  "security",
  "integrations",
  "about",
  "reset",
] as const satisfies readonly RouteSectionKey[];

/**
 * 桌面左侧导航 = **10 个分区，与移动端同名同序**（用户 2026-11-06「3 可以」：
 * 设置 9 分区双栏，原 4 容器归并退役）。旧路由键（files / storage / security）
 * 仍合法，深链落到它们所属的那一页：files/storage → storageFiles，security → about。
 */
export const DESKTOP_NAV = [
  { key: "profile", labelKey: "settings.item.profile", iconKey: "user" },
  { key: "general", labelKey: "settings.item.general", iconKey: "sliders" },
  { key: "appearance", labelKey: "settings.item.appearance", iconKey: "palette" },
  { key: "chatStyle", labelKey: "settings.item.chatStyle", iconKey: "bubble" },
  { key: "notifications", labelKey: "settings.item.notification", iconKey: "bell" },
  { key: "network", labelKey: "settings.item.network", iconKey: "wifi" },
  { key: "storageFiles", labelKey: "settings.item.storageFiles", iconKey: "storage" },
  { key: "integrations", labelKey: "settings.item.integrations", iconKey: "link" },
  { key: "about", labelKey: "settings.item.about", iconKey: "info" },
  { key: "reset", labelKey: "settings.item.reset", iconKey: "rotate" },
] as const satisfies readonly {
  key: RouteSectionKey;
  labelKey: string;
  iconKey: DesktopIconKey;
}[];

/** 旧路由键 → 导航里真实存在的那一页（不再有 4 容器归并层）。 */
export const DESKTOP_LEGACY_LANDING: Partial<Record<RouteSectionKey, RouteSectionKey>> = {
  files: "storageFiles",
  storage: "storageFiles",
  security: "about",
};

/** 移动端旧键归一；未知键原样返回，由调用方判 SECTIONS 是否存在。 */
export function normalizeMobileSectionKey(key: string): string {
  return (MOBILE_ALIASES as Record<string, string>)[key] ?? key;
}
