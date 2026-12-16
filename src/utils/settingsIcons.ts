/**
 * 设置分区图标映射（桌面侧栏与移动一级列表共用一份）。
 * 图标名是 Lucide 风格标识，两个外壳只负责渲染；避免两边各写一张表慢慢漂移。
 */
import type { IconName } from "@/components/ui/iconRegistry";
import type { DesktopIconKey } from "@/utils/settingsManifest";

export const SETTINGS_ICONS: Record<DesktopIconKey, IconName> = {
  user: "user-round",
  sliders: "sliders-horizontal",
  palette: "palette",
  bubble: "message-square",
  bell: "bell-ring",
  wifi: "wifi",
  storage: "hard-drive",
  link: "link2",
  info: "info",
  rotate: "rotate-ccw",
};
