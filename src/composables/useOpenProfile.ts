import { useRouter } from "vue-router";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { t } from "@/i18n";
import { selfFriendOf } from "@/utils/selfChat";
import type { ProfileTarget } from "@/types";

export interface OpenProfileOptions {
  onUnknown?: (deviceId: string) => void;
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
