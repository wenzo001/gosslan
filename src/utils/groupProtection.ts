/**
 * 群保护级别徽标的展示口径（只读提示，不参与发送 / 换钥门控）。
 * 管理入口另用下方 `groupManagementAllowed`：它只看“本次读取是否失败”和可缓存的
 * 成功数据，刷新中保留上一次成功档位以避免正在编辑的控件被卸载；读取失败时连群主
 * 也隐藏（后端此时会 fail closed，不能显示看似可用但必然失败的管理按钮）。
 *
 * 后端 `get_group_protection_level` 有三种成功值：`"v2"`（整群确认处于新版保护且本机
 * 持有当前群钥）、`"legacy"`（从未接受签名状态的真旧版）与 `"unknown"`（已有签名治理
 * 权威但当前保护能力不完整：缺当前群钥/缺自证/名册漂移等）；读取或校验失败返回 Err。
 * 这里再做一道展示层收口：只有精确的 `"v2"` 才显示新版保护；`"unknown"` 与读取失败都
 * 显示「保护级别未知」——不拿缓存里上一次的 v2 顶替，也不把未知说成旧版。
 */
import type { QueryClient } from "@tanstack/vue-query";
import { invalidatePanels, panelKey } from "./panelQuery.ts";

export const GROUP_PROTECTION_QUERY = "groupProtection";

/** 后端成功值 + 前端展示用的未知档（仅由读取失败 / 非预期返回值产生）。 */
export type GroupProtectionView = "v2" | "legacy" | "unknown";

/** 与 `panelKey` 同源，按群分键；切群时 A 群的慢响应不会写进 B 群。 */
export const groupProtectionKey = (groupId: string) => panelKey(GROUP_PROTECTION_QUERY, groupId);

/** `groups-updated` 失效半径：只打当前打开的群；不传群时命中所有群。 */
export function invalidateGroupProtection(client: QueryClient, groupId?: string | null) {
  return invalidatePanels(client, GROUP_PROTECTION_QUERY, groupId);
}

/**
 * `groups-updated` 载荷（群 id，旧事件可能为空）是否应触发当前群的保护级别重读。
 * 别的群变了不重读本群；没有载荷时保守地按「可能是本群」处理。
 */
export function groupProtectionEventAffects(
  eventGroupId: string,
  openGroupId: string | null,
): boolean {
  return !!openGroupId && (!eventGroupId || eventGroupId === openGroupId);
}

/**
 * 把一次查询结果映射成可见的保护级别：
 * - 读取中（含重开 / `groups-updated` 失效后的重新读取）⇒ `null`：上次缓存里的 `"v2"`
 *   不能顶替这次的结果，先不展示结论；
 * - 读取失败（哪怕缓存里还留着上次的 `"v2"`）⇒ `"unknown"`：失败的刷新绝不能被当成新版；
 * - 首次读取中（`data === undefined`）⇒ `null`：不抢跑、不下结论；
 * - 只有精确的 `"v2"` 才是 v2；`"legacy"` 保持 legacy；后端 `"unknown"` 与其它未知
 *   形状（含前后端版本不一致）⇒ `"unknown"`。
 */
export function groupProtectionView(state: {
  fetching: boolean;
  failed: boolean;
  data: unknown;
}): GroupProtectionView | null {
  if (state.fetching) return null;
  if (state.failed) return "unknown";
  if (state.data === undefined) return null;
  return state.data === "v2" ? "v2" : state.data === "legacy" ? "legacy" : "unknown";
}

/**
 * 成员面板管理入口的权限口径（与后端实际治理判断分别表达）：
 * - 读取失败 ⇒ 管理入口一律关闭（包括群主；本地身份换钥/状态损坏时后端必然拒绝）。
 * - 群主：成功回 `v2`/`unknown`/`legacy` 都保留管理入口；`unknown` 可能只是保护能力
 *   暂不完整，群主的签名管理权并未因此交给 legacy 管理员。刷新期间保留上次成功数据。
 * - 管理员：只有从未接受签名状态的真 legacy 群可管理；v2/unknown 不允许。
 * - 首次查询尚未返回（`data === undefined`）时仅群主保留入口，不先向管理员开放。
 */
export function groupManagementAllowed(state: {
  isOwner: boolean;
  isAdmin: boolean;
  failed: boolean;
  data: unknown;
}): boolean {
  if (state.failed) return false;
  if (state.isOwner) {
    return (
      state.data === undefined ||
      state.data === "v2" ||
      state.data === "legacy" ||
      state.data === "unknown"
    );
  }
  return state.isAdmin && state.data === "legacy";
}
