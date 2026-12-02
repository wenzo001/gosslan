import { useRouter } from "vue-router";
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

  function openProfile(deviceId: string): boolean {
    const id = (deviceId ?? "").trim();
    if (!id) return false;
    if (id === app.device?.device_id) {
      void router.push({ name: app.isMobile ? "profile" : "settings" });
      return true;
    }
    if (!resolveProfileTarget(id)) {
      if (opts.onUnknown) {
        opts.onUnknown(id);
        return true;
      }
      app.toast(t("chat.header.profileUnavailable"), "info");
      return false;
    }
    if (app.isMobile) app.mobileView = "chat";
    void router.push({ name: "friend", params: { friendId: id } });
    return true;
  }

  return { openProfile, resolveProfileTarget };
}
