import { useRouter } from "vue-router";
import { pushRoute } from "@/router/navigation";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { t } from "@/i18n";
import { selfFriendOf } from "@/utils/selfChat";
import type { ProfileTarget } from "@/types";

export interface OpenProfileOptions {
  onUnknown?: (deviceId: string) => void;
}

/**
 * 两个资料目标是不是「同一个人的同一份身份」。
 *
 * ## 为什么不比全部字段（2026-12-02）
 * `resolveProfileTarget` 每次返回新对象（`{...friend}` 浅拷贝）。布局里的路由 watcher
 * 原先依赖 `chat.peers`，而后者每 300ms 换一次引用 ⇒ **每拍都重建一次资料对象** ⇒
 * 资料页整块组件重绘，用户看到的就是「页面一直在闪」。
 *
 * 真正需要重建对象的只有"身份变了"：换了人、好友关系变了、来源档位变了
 * （peer → friend）、共同群列表变了。`online` / 昵称 / 头像 / 连接信息都是**会自己更新
 * 的展示字段**，资料页按 device_id 实时订阅即可 —— 把它们算进比较才是错的，
 * 那等于每次心跳都重建整个页面。
 */
export function sameProfileTarget(
  a: ProfileTarget | null,
  b: ProfileTarget | null,
): boolean {
  if (!a || !b) return a === b;
  if (
    a.device_id !== b.device_id ||
    a.source !== b.source ||
    a.isFriend !== b.isFriend ||
    a.onlineKnown !== b.onlineKnown ||
    a.commonGroups.length !== b.commonGroups.length
  ) {
    return false;
  }
  return a.commonGroups.every(
    (group, index) =>
      group.id === b.commonGroups[index]?.id && group.name === b.commonGroups[index]?.name,
  );
}

export function useOpenProfile(opts: OpenProfileOptions = {}) {
  const app = useAppStore();
  const chat = useChatStore();
  const router = useRouter();

  function commonGroups(deviceId: string) {
    return chat.groups
      .filter((group) => group.members.includes(deviceId))
      .map((group) => ({ id: group.id, name: group.name }));
  }

  function resolveProfileTarget(deviceId: string): ProfileTarget | null {
    const id = (deviceId ?? "").trim();
    if (!id) return null;
    if (id === app.device?.device_id) {
      const self = selfFriendOf(app.device, app.present);
      if (!self) return null;
      return {
        ...self,
        isFriend: false,
        source: "self",
        onlineKnown: true,
        commonGroups: [],
      };
    }
    const friend = chat.friends.find((item) => item.device_id === id);
    if (friend) {
      return {
        ...friend,
        isFriend: true,
        source: "friend",
        onlineKnown: true,
        commonGroups: commonGroups(id),
      };
    }
    const peer = chat.peers.find((item) => item.device_id === id);
    if (peer) {
      return {
        device_id: peer.device_id,
        nickname: peer.nickname,
        avatar: peer.avatar,
        device_type: peer.device_type,
        online: !!peer.link,
        isFriend: false,
        source: "peer",
        onlineKnown: true,
        commonGroups: commonGroups(id),
      };
    }
    if (chat.groups.some((group) => group.members.includes(id))) {
      return {
        device_id: id,
        nickname: chat.nicknameOf(id),
        avatar: null,
        device_type: "unknown",
        online: false,
        isFriend: false,
        source: "member",
        onlineKnown: false,
        commonGroups: commonGroups(id),
      };
    }
    return null;
  }

  /**
   * 真正执行「看这个人的资料」的导航。
   *
   * ## 为什么返回值是「有没有真的导航」
   * 浮层（群管理面板、成员卡）关闭时会把自己压入的历史条目 `history.back()` 掉
   * （`useBackLayer`）。如果关闭早于导航写进历史，那次 back 会把刚推进的资料页原路退回 ——
   * 用户 2026-12-02 实测症状就是「点查看资料没跳，还在群聊天里」。
   * 所以调用方要 `await` 它，**导航落地之后**再关面板；此时那层条目的 URL 已经变了，
   * `back()` 的守卫（`location.href !== href`）只摘登记、不撤销导航。
   *
   * `false` = 没有发生路由跳转（对方无法解析，或已交给 `onUnknown` 兜底）——
   * 这种情形面板应当保持打开，别把一个还开着的列表关掉。
   */
  async function navigateToProfile(id: string): Promise<boolean> {
    if (id === app.device?.device_id) {
      await pushRoute(router, { name: app.isMobile ? "profile" : "settings" });
      return true;
    }
    if (!resolveProfileTarget(id)) {
      if (opts.onUnknown) {
        opts.onUnknown(id);
        return false;
      }
      app.toast(t("chat.header.profileUnavailable"), "info");
      return false;
    }
    if (app.isMobile) app.setMobileView("chat");
    await pushRoute(router, { name: "friend", params: { friendId: id } });
    return true;
  }

  function openProfile(deviceId: string): boolean {
    const id = (deviceId ?? "").trim();
    if (!id) return false;
    // 返回值只表示「已发起」：导航本身是异步的，想看它什么时候落地用 `openProfileAndWait`。
    void navigateToProfile(id);
    return true;
  }

  /** 可等待的版本：浮层关闭必须先等它 resolve（见 `navigateToProfile` 的说明）。 */
  async function openProfileAndWait(deviceId: string): Promise<boolean> {
    const id = (deviceId ?? "").trim();
    if (!id) return false;
    return navigateToProfile(id);
  }

  return { openProfile, openProfileAndWait, resolveProfileTarget };
}
