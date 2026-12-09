import { currentLocale, t } from "@/i18n";
import { computed, toValue, type CSSProperties, type MaybeRefOrGetter } from "vue";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { findPreset, parsePeerStyle, readableToneOn, resolveChatColors, UI_TONE_INKS } from "@/utils/chatStyle";
import { selectionColor } from "@/utils/color";
import { fmtDateTime, fmtTimeDivider } from "@/utils/time";
import { shouldShowTimeDivider } from "@/utils/previewMetrics";
import { shouldShowNickname, type MessageGroupSide } from "@/utils/messageKinds";
import { normalizeSendState } from "@/utils/messages";
import { fileFailReasonText } from "@/utils/fileFailReason";
import { isLongHoldWaiting, isWaitingForPeer } from "@/utils/sendWaiting";
import { useNowMs } from "@/utils/nowTick";
import type { MessageRecord } from "@/types";

/**
 * 气泡角标状态与归一化在 `utils/messages.ts`（纯函数，能直接被 node:test 覆盖）；
 * 这里只 re-export 类型，保持既有 `import type { SendState } from "…/useMessageDisplay"` 的调用处不变。
 */
export type { SendState } from "@/utils/messages";

/**
 * 消息外观与版面判定（气泡配色、时间行、发送状态）。
 * MessageItem 与其子组件共用同一份判定，避免两边各写一套导致布局错位。
 */
export function useMessageDisplay(opts: {
  message: MaybeRefOrGetter<MessageRecord>;
  prev: MaybeRefOrGetter<MessageRecord | null | undefined>;
  isGroup: MaybeRefOrGetter<boolean>;
  /** 连续消息合并位置：群聊只在组首显示昵称（与估高端同一个判定）。 */
  groupSide?: MaybeRefOrGetter<MessageGroupSide>;
  /**
   * 强制按「对方」渲染（群机器人代发的消息：sender_id 是本机，但视觉上要像群成员）。
   * 返回 true 时 mine 恒 false —— 气泡靠左、显示头像与昵称。
   */
  forceIncoming?: MaybeRefOrGetter<boolean>;
}) {
  const app = useAppStore();
  const message = computed(() => toValue(opts.message));
  const prev = computed(() => toValue(opts.prev) ?? null);
  const isGroup = computed(() => toValue(opts.isGroup));

  const mine = computed(
    () => !toValue(opts.forceIncoming ?? false) && message.value.sender_id === app.device?.device_id,
  );

  /** 我发的消息用我的样式；对方发的优先用对方广播的样式（未同步过则回退本机）。 */
  const preset = computed(() => {
    if (!mine.value) {
      const raw = app.peerStyles[message.value.sender_id];
      if (raw) return findPreset(parsePeerStyle(raw).preset);
    }
    return findPreset(app.chatStyle.preset);
  });
  /** 气泡配色："theme" 预设按当前主题色运行时派生（本机消息跟随我的主题色，
   *  对方消息按对方广播的偏好渲染），其余预设取表中明/暗值。 */
  const colors = computed(() => resolveChatColors(preset.value.key, app.themeColor, app.dark));

  /** 本条在连续消息组里的位置。判定由会话层（`ChatWindow.groupSideAt`）算好传进来，
   *  与 `messageHeight` 的估高共用同一个函数；没传就是独占一条。 */
  const groupSide = computed<MessageGroupSide>(() =>
    opts.groupSide ? toValue(opts.groupSide) : "single",
  );

  /**
   * 连续消息的四角：**与相邻那一条齐平的那一侧**收成小角，外侧仍是胶囊。
   *
   * 这段必须待在内联样式里。上一版把它写在样式表的
   * `.msg-stack[data-pos="…"] .gosslan-bubble-text` 上，而气泡的 `border-radius`
   * 本来就出自下面的 `bubbleStyle` ⇒ 内联压过样式表，四角实测恒为 18px，
   * 「合并」这件事只剩间距生效（2026-10-23 探针新加的那格连续消息量具抓出来的）。
   * 值仍只取令牌，像素不在这里。
   */
  const stackRadii = computed<Pick<
    CSSProperties,
    "borderTopLeftRadius" | "borderTopRightRadius" | "borderBottomLeftRadius" | "borderBottomRightRadius"
  >>(() => {
    const full = "var(--gosslan-bubble-radius, 4px)";
    const tight = "var(--gosslan-bubble-radius-tight, 6px)";
    const side = groupSide.value;
    const top = side === "middle" || side === "last" ? tight : full;
    const bottom = side === "middle" || side === "first" ? tight : full;
    return {
      borderTopLeftRadius: top,
      borderTopRightRadius: top,
      borderBottomLeftRadius: bottom,
      borderBottomRightRadius: bottom,
    };
  });

  /** 气泡：圆角/尖角取微信式，配色仍由用户预设决定（--bubble-bg 供尖角取色）。 */
  const bubbleStyle = computed<CSSProperties>(
    () =>
      ({
        "--bubble-bg": mine.value ? colors.value.mineBubble : colors.value.otherBubble,
        background: "var(--bubble-bg)",
        color: mine.value ? colors.value.mineText : colors.value.otherText,
        ...stackRadii.value,
        border: mine.value ? "1px solid transparent" : "1px solid var(--gosslan-border)",
        // 尖角描边取这条消息自己的边框色（`mine` 的边框是透明的 ⇒ 描边也透明，形状只靠填充）。
        // 用户 2026-10-23：「气泡有边框、尾巴没有 ⇒ 接缝对不上」——尾巴与气泡必须同一支线色。
        "--bubble-line": mine.value ? "transparent" : "var(--gosslan-border)",
        position: "relative",
        // 真实底色（hex），供子组件 mentionHighlightColor 算对比度。
        // CSS 变量字符串无法传入 contrastRatio，必须额外挂一个真实值。
        "--bubble-bg-raw": mine.value ? colors.value.mineBubble : colors.value.otherBubble,
        // 气泡内的选区颜色（style.css 的 `.msg-shell ::selection` 直接铺它）。
        // 亮色自己气泡 = 主题色实底；全局「主题色 30%」叠上去同色相 ⇒ 选中范围看不出来，
        // 所以这里按**这块底色 + 正文色**现算一个同时满足「看得见、读得清」的实色
        // （见 utils/color.selectionColor，测试矩阵在 utils/selectionColor.test.ts）。
        "--bubble-selection": selectionColor(
          mine.value ? colors.value.mineBubble : colors.value.otherBubble,
          mine.value ? colors.value.mineText : colors.value.otherText,
          app.themeColor,
        ),
      }) as CSSProperties,
  );

  /**
   * 卡片型气泡（文件/合并/任务）的统一配色。
   *
   * 2026-10-25 用户口径：自己发的卡片必须跟自己的主题气泡同色（"文件/代码卡片/超长文本
   * 的气泡颜色好像还是固定的……应该是统一的"），对方卡片保持中性。
   * 所有前景色都从这一处派生，组件里不许再写第二份 `--gosslan-card-ink`：
   *  - `--card-ink` / `--card-ink-soft`：正文与次要文字；
   *  - `--card-line`：边框与分隔线；
   *  - `--card-chip`：浅底 chip / 图标井 / 进度槽；
   *  - `--card-action`：卡片里的操作文字（对方 = 主题色，自己 = 气泡文字色）；
   *  - `--card-danger` / `--card-warning`：在 `mineBubble` 上现算到 ≥4.5 的语气色。
   * 代码卡片不读这里（`MessageCodeBubble` 保留 `CODE_SURFACE`）。
   */
  const cardStyle = computed<CSSProperties>(() => {
    const mineCard = mine.value;
    const bg = mineCard ? colors.value.mineBubble : "var(--gosslan-card)";
    const ink = mineCard ? colors.value.mineText : "var(--gosslan-card-ink)";
    const line = mineCard ? "transparent" : "var(--gosslan-card-line)";
    const tone = app.dark ? "dark" : "light";
    const vars: Record<string, string> = {
      "--bubble-bg": bg,
      "--bubble-line": line,
      "--card-ink": ink,
      "--card-ink-soft": `color-mix(in srgb, ${ink} 88%, ${bg})`,
      "--card-line": mineCard
        ? `color-mix(in srgb, ${ink} 18%, transparent)`
        : "var(--gosslan-card-line)",
      "--card-chip": mineCard
        ? `color-mix(in srgb, ${ink} 10%, ${bg})`
        : "var(--gosslan-hover)",
      "--card-action": mineCard ? "var(--card-ink)" : "var(--gosslan-primary)",
      "--card-danger": mineCard
        ? readableToneOn(colors.value.mineBubble, UI_TONE_INKS.danger[tone])
        : "var(--gosslan-danger-ink)",
      "--card-warning": mineCard
        ? readableToneOn(colors.value.mineBubble, UI_TONE_INKS.warning[tone])
        : "var(--gosslan-warning-text-ink)",
    };
    // 真实 hex 只在自己卡片上有（对方卡片是 CSS token，读不到 hex）——供 mention 对比度现算。
    if (mineCard) vars["--bubble-bg-raw"] = colors.value.mineBubble;
    // 自己的卡片同样吃主题色实底 ⇒ 选区基准与气泡同一条判据；对方卡片是中性格子，
    // 不设这个变量，继续走 style.css 里「主题色 30%」的全局那条。
    if (mineCard) vars["--bubble-selection"] = selectionColor(colors.value.mineBubble, colors.value.mineText, app.themeColor);
    return {
      ...vars,
      background: "var(--bubble-bg)",
      color: "var(--card-ink)",
      borderRadius: "var(--gosslan-bubble-radius, 4px)",
      border: "1px solid var(--bubble-line)",
      // 不加阴影：学微信，纯色卡片 + 1px 描边就够，阴影反而显脏
      position: "relative",
    } as CSSProperties;
  });

  /** 这一条前面要不要插时间分割行。阈值与判定都取自 `previewMetrics` ——
   *  估算端（`messageHeight`）用的是同一个函数，因为分割行自己占 32px，
   *  两边判得不一致就会让相邻消息互相遮挡。 */
  const showTimeDivider = computed(() =>
    shouldShowTimeDivider(message.value.ts, prev.value?.ts),
  );
  const showNickname = computed(() =>
    shouldShowNickname({
      isGroup: isGroup.value,
      mine: mine.value,
      kind: message.value.kind,
      atGroupStart: groupSide.value === "first" || groupSide.value === "single",
    }),
  );

  const fullTime = computed(() => fmtDateTime(message.value.ts));
  const timeDividerText = computed(() => fmtTimeDivider(message.value.ts, t, currentLocale()));

  const sendState = computed(() => normalizeSendState(message.value.status));
  /**
   * 停在这一格太久 ⇒ 它其实是在等对端上线（2026-11-27 起不再按 7 天判死）。
   * 判据在 `utils/sendWaiting`（纯函数、有边界用例）；这里把"现在几点"与
   * "对端在线状态"喂给它 —— J2-5：明确离线时排队态不再等满 2 分钟才可分。
   */
  const nowMs = useNowMs();
  const chat = useChatStore();
  const sendWaiting = computed(() =>
    isWaitingForPeer(
      {
        status: message.value.status,
        ts: message.value.ts,
        msgId: message.value.msg_id,
        peerOnline: chat.peerOnlineOf(message.value.conv_id),
      },
      nowMs.value,
    ),
  );
  /** 超过 7 天仍在等：文案/图标升级为「长期待补发」，但不改任何数据状态。 */
  const longWaiting = computed(() =>
    isLongHoldWaiting(
      {
        status: message.value.status,
        ts: message.value.ts,
        msgId: message.value.msg_id,
        peerOnline: chat.peerOnlineOf(message.value.conv_id),
      },
      nowMs.value,
    ),
  );
  const receiptTitle = computed(() => {
    switch (sendState.value) {
      case "sending":
        return longWaiting.value
          ? t("msg.waitingForPeerLong")
          : sendWaiting.value
            ? t("msg.waitingForPeer")
            : t("msg.sending");
      case "sent":
        return t("msg.sending");
      case "delivered":
        return t("msg.delivered");
      case "read":
        return t("msg.read");
      case "failed": {
        // 有码就说得出为什么（DB v14→v15 的 `fail_code`）。没码是**一个要说出口的状态**：
        // v15 之前的老行、以及原因只是自由文本的那一族失败（文件传输），都没有码 ⇒
        // 这里回落到通用文案，绝不把裸码念给用户（`fileFailReasonText` 的回落也是同一口径）。
        const code = message.value.fail_code;
        if (!code) return t("msg.sendFailed");
        return t("msg.sendFailedWith", { reason: fileFailReasonText(code, t) });
      }
      // 用户主动取消。`messages.status='cancelled'` 已经写了好几个版本，而这份映射里
      // 一直没有它 ⇒ 取消掉的发送回执走 default 返回**空串**：图标位是空的、读屏也什么都
      // 读不到，用户只能靠"内容没发出去"反推自己按过取消。与 INV-P26 的口径一起补上：
      // 取消与失败是两格，各自都要有能看见的名字。
      case "cancelled":
        return t("msg.canceled");
      case "partial_cancelled":
        return t("msg.partialCanceled");
      case "unknown":
        return t("msg.stateUnknown");
      default:
        return "";
    }
  });

  return {
    mine,
    sendWaiting,
    bubbleStyle,
    cardStyle,
    showTimeDivider,
    showNickname,
    fullTime,
    timeDividerText,
    sendState,
    longWaiting,
    receiptTitle,
  };
}
