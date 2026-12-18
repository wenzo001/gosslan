<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { t } from "@/i18n";
import BubbleTail from "@/components/message/BubbleTail.vue";
import { computed, nextTick, ref, watch, type CSSProperties } from "vue";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useAppStore } from "@/stores/useAppStore";
import { PREVIEW_LINES, textColumns } from "@/utils/previewMetrics";
import { clampPreview } from "@/utils/previewTruncate";
import { usePreviewColumns } from "@/composables/usePreviewColumns";
import { useMessageSegments, type MessageSegment } from "@/composables/useMessageSegments";
import { pureEmojiTokens } from "@/utils/emojiOnly";
import MessageLinkText from "@/components/message/MessageLinkText.vue";
import MentionToken from "@/components/message/MentionToken.vue";
import { mentionHighlightBg, mentionHighlightColor } from "@/utils/chatStyle";
import { parseQuote } from "@/utils/quote";
import { renderBotMessage } from "@/utils/botMessage";

const props = defineProps<{
  content: string;
  bubbleStyle: CSSProperties;
  cardStyle: CSSProperties;
  /** 超过预览行数：正文截断为固定行数，「展开显示」走独立 Modal。 */
  clamped: boolean;
  copied: boolean;
  /**
   * 这条消息来自**通知机器人**（conv_id 以 `bot:` 开头）。外部正文按不可信处理：
   * 用 `utils/botMessage.ts` 的 marked + DOMPurify 白名单渲染 Markdown。
   */
  isBot?: boolean;
  /** botmsg-md-* = Markdown 正文；其它机器人消息按纯文本（防止 # / * 被误解析）。 */
  msgId?: string;
  /** 群机器人消息的富文本标记（群消息走协议层 msg_id，没有 `botmsg-md-` 前缀，靠消息自带标记）。 */
  botMarkdown?: boolean;
  /** 自己的消息气泡尖角朝右、对方朝左，指向头像。 */
  mine: boolean;
  /** 群成员名列表：正文里的 @name 按此高亮（不传不高亮）。 */
  mentionNames?: string[];
  /**
   * 查看者自己是谁（本机昵称 + 本地化标签）。传了以后，正文里 @到我自己 的那一段
   * 渲染成「@你」并加重（用户 2026-09-26）。刻意由调用方传而不是在这里读 store ——
   * 本组件是纯展示件（与 `mine` 同理），且**同一份文本在两端渲染成不同标签**，
   * 绝不能在发送/落库侧改文案（那会污染对端视图与历史）。
   */
  selfMention?: { name: string; label: string; id?: string } | null;
  /** @ 的落点（#122）：传了才按身份判「这一段属于谁」，不传按昵称兜底。 */
  mentionTargets?: { id: string; name: string; n: number }[] | null;
  /**
   * 移动端「选择文字」模式（用户 2026-09-13）：
   * 触屏下气泡默认**不可选**（长按归消息菜单），只有进入这个模式才开放原生选字。
   * 见 style.css 里 `@media (pointer: coarse)` 的说明。
   */
  selectMode?: boolean;
  /** 单聊显示气泡尾巴；群聊不显示（2026-10-23：群聊改为无尾巴的整体气泡）。 */
  tail?: boolean;
}>();
const emit = defineEmits<{
  (e: "expand", content: string): void;
  (e: "copy", content: string): void;
  (e: "locate", msgId: string): void;
}>();

/**
 * 进入「选择文字」模式时**自动选中整条正文**：系统那条「复制/全选」工具条只有存在选区时
 * 才会弹出来 —— 不自动选的话用户会以为"点了没反应"（他只看到气泡变了下样子）。
 * 随后用户可以拖手柄调整范围（系统的选区手柄就是为此存在的）。
 */
const contentEl = ref<HTMLElement | null>(null);
watch(
  () => props.selectMode,
  async (on) => {
    if (!on) return;
    await nextTick();
    const el = contentEl.value;
    const sel = window.getSelection();
    if (!el || !sel) return;
    const range = document.createRange();
    range.selectNodeContents(el);
    sel.removeAllRanges();
    sel.addRange(range);
  },
);

const app = useAppStore();

/** 截断行数由 PREVIEW_LINES 驱动，避免 Tailwind 类名与估算常量各写一份。
 *
 *  ⚠️ 2026-11-08 起它只是**几何兜底**，不再是「截断」本身：正文在进 DOM 前已按字符预算
 *  切短（见 `preview`），正常情况下这里一行都不会溢出、也不会由浏览器再补一个省略号。
 *  留着是因为「量到的列数」要等挂载后才知道，首帧与极端窄窗仍需要它保证「永远不超过 5 行」。
 *  用户要的「真的点点点」来自 `preview.text` 结尾的 U+2026，不是这里的 `-webkit-line-clamp`。 */
const clampStyle = computed<CSSProperties>(() =>
  props.clamped
    ? {
        display: "-webkit-box",
        WebkitBoxOrient: "vertical",
        WebkitLineClamp: PREVIEW_LINES,
        overflow: "hidden",
      }
    : {},
);
const finalStyle = computed<CSSProperties>(() => ({
  ...(props.clamped ? props.cardStyle : props.bubbleStyle),
  fontSize: "var(--gosslan-msg-size, 14px)",
}));

// ---------------- 引用解析 ----------------
// 引用消息渲染成引用块（左侧竖线 + 灰字），带 msg_id 时可点击跳转原消息。
// 解析规则统一在 `utils/quote.ts` —— 截断判定、高度估算、复制路径都在用同一份，
// 在这里再写一遍迟早会分叉（历史上「正文正好 5 行却多出展开条」就是这么来的）。
const parsed = computed(() => {
  const q = parseQuote(props.content);
  return { quote: q.header, body: q.body, msgId: q.msgId };
});
/**
 * 纯表情候选（用户 2026-12-18）：机器人/截断/引用不参与。纯表情没有气泡内边距与描边，
 * 不能交给普通文本的列宽量具 —— 否则会把「可用文本宽」多写一截（px-3 两侧 + 描边），
 * 虚拟列表给普通文本少估一行。真正渲染前还会用 `largeEmoji` 与实际切段核对一次。
 */
const largeEmojiTokens = computed(() => {
  if (props.isBot || props.clamped || parsed.value.quote) return null;
  return pureEmojiTokens(props.content);
});

/**
 * 截断预算的列数：首帧用 `textColumns(fontSize)` 的估算值，挂载后换成这一格的**实测**列数
 * （窄窗 / 宽窗 / 用户改了正文字号都能自动跟上）。量的是正文 div 自己。
 */
const bodyEl = ref<HTMLElement | null>(null);
const columns = usePreviewColumns(
  () => (largeEmojiTokens.value ? null : bodyEl.value),
  textColumns(app.chatStyle.fontSize),
);

/**
 * 进 DOM 的正文：只有 `clamped` 才切，装得下就一个字符都不动。
 * 结尾的「…」是**真的字符**（`ELLIPSIS`），不是 `text-overflow` 画的。
 */
const preview = computed(() => {
  if (!props.clamped) return { text: parsed.value.body, truncated: false };
  return clampPreview(parsed.value.body, { lines: PREVIEW_LINES, columns: columns.value });
});

/**
 * 渲染段：text / link / mention / emoji，按段渲染（不拼 HTML，天然防 XSS）。
 * 切段循环单源在 `composables/useMessageSegments`（DUP-06：这三份拷贝曾逐字相同）。
 *
 * ⚠️ 送进去的是 `preview.text` **不是**原文（2026-11-08）：长文本在进 DOM 之前就按
 * 「5 行 × 本格实际列数」的字符预算截短、结尾补真实「…」。整段塞进 DOM 再让 CSS 裁
 * 会让每一条长消息都带着完整正文（以及其中的链接/表情 `<img>`）参与排版与重排。
 * 因为截断发生在切段**之前**，链接/表情 token 不会被切出半个标签。
 */
const segments = useMessageSegments(
  () => preview.value.text,
  () => props,
);

/**
 * 纯表情放大（用户 2026-12-18）：整条消息只有 1~3 枚普通表情（[名字]）且没有文字，
 * 放大成大表情；超过 3 枚或混了文字（含引用头）保持原来的行内文本渲染。
 * 机器人消息走各自的 Markdown/纯文本分支，不参与。
 */
const largeEmoji = computed(() => {
  const tokens = largeEmojiTokens.value;
  if (!tokens) return null;
  const list = segments.value.filter(
    (s): s is Extract<MessageSegment, { kind: "emoji" }> => s.kind === "emoji",
  );
  return list.length === tokens.length ? list : null;
});

/** 纯表情放大不挂气泡（用户 2026-12-18）：去掉底色/描边/圆角/内边距/阴影，只留表情本体。 */
const bareEmojiStyle: CSSProperties = {
  background: "transparent",
  border: "0 none",
  borderRadius: "0",
  padding: "0",
  boxShadow: "none",
};

/**
 * @提及 高亮文字色（微信式蓝字）：按主题色派生，并以当前气泡的实际底色
 * 校验对比 ≥4.5——预设差异被天然覆盖。
 * 不直接用主题色：text-primary 在浅蓝气泡上对比只有 2.94（历史坑）。
 *
 * ⚠️ 气泡底色是 CSS 变量字符串（"var(--bubble-bg)"），contrastRatio 算不了——
 * 必须先 resolve 成真实色：bubbleStyle 里 --bubble-bg 是 inline 设置的真实 hex
 * （不是 CSS var），getComputedStyle 能读出来。
 */
function resolveBgColor(style: CSSProperties | undefined, el: HTMLElement | null): string {
  if (!style) return "";
  // 优先读我们塞进去的 --bubble-bg-raw（真实 hex，bubbleStyle 有，cardStyle 没有）
  const raw = (style as Record<string, unknown>)["--bubble-bg-raw"];
  if (typeof raw === "string" && raw.startsWith("#")) return raw;
  // fallback：从 DOM 上解析 --bubble-bg（也是 inline 设置的真实 hex）
  if (el) {
    const cs = getComputedStyle(el);
    const v = cs.getPropertyValue("--bubble-bg").trim();
    if (v && v.startsWith("#")) return v;
  }
  return "";
}
const mentionFg = computed(() => {
  const bg = resolveBgColor(props.clamped ? props.cardStyle : props.bubbleStyle, contentEl.value);
  return mentionHighlightColor(app.themeColor, app.dark, bg);
});

/** @提及 淡背景：取 mentionFg（主题色派生）的低透明度，做成互联网公司式的浅色块。
 *  配方本身（16% 与 `color-mix` 的写法）只有一份家：`utils/chatStyle.ts::mentionHighlightBg`。 */
const mentionBg = computed(() => mentionHighlightBg(mentionFg.value));

/** 点击链接：调 Tauri opener 走系统默认浏览器；失败 toast 提示。 */
async function openLink(href: string) {
  /**
   * 「选择文字」模式下点链接**不打开**：那一模式下手指落在正文上是在挪选区/定位，
   * 而 `<a>` 的 click 照旧会合成 —— 拉系统浏览器等于把用户正在调的选区打断。
   * （`swallowLongPressRelease` 只吞"弹面板那一次"抬手，管不到进入选择模式之后的 tap。）
   * 这一下点击不白费：它会把选区收起来，于是自动退出选择模式，再点就是正常打开。
   */
  if (props.selectMode) return;
  try {
    await openUrl(href);
  } catch (e) {
    app.toastError(e, t("msg.openLinkFail"));
  }
}
</script>

<template>
  <!-- 气泡排版（用户 2026-09-12 反馈：「气泡高度太高了，不如微信里和谐；字重又太细了，
       一眼看上去不够清晰」）：
       - 纵向内边距 py-2(16px 合计) + leading-[1.4286]（14px 字号下行高 20px）⇒ 内容盒 36px；
       - `font-medium`(500)：比默认 400 更清晰，又不至于到 600 显得"加粗标题"。
       ⚠️ 这三个值都被 `utils/previewMetrics.ts` 的 `TEXT_LINE_RATIO` / `TEXT_BUBBLE_PADDING`
       镜像用于虚拟列表高度估算 —— **改这里必须同步改那里**，否则相邻消息会互相遮挡
       （该文件顶部写明了这条契约）。 -->
  <!-- ⚠️ 气泡根也 `select-text`（用户 2026-09-13：「鼠标去划选不中，刚选中立马取消」）：
       正文被 `px-3 py-1.5` 的内边距包着，从内边距或气泡边缘起拖时选区锚点落在
       "不可选"区域上，WebKit 会立刻把选区收敛掉 —— 表现就是"刚选中就没了"。
       刻意**不用** `.gosslan-selectable` 这个类：它同时是"移动端长按让路给原生选字"的
       标记，标到气泡根上会让长按再也弹不出操作面板（气泡正是长按的主落点）。 -->
  <div
    class="group gosslan-bubble-text select-text relative min-w-0 px-3 py-2 font-medium leading-[1.4286]"
    :class="[selectMode ? 'gosslan-selecting' : '', largeEmoji ? 'p-0' : '']"
    :style="largeEmoji ? [finalStyle, bareEmojiStyle] : finalStyle"
  >
    <!-- ⚠️ 这一层只为了框住「引用块 + 正文」，让「选择文字」的全选范围=
         用户在这个气泡里看得见的内容。引用块与正文是兄弟节点，ref 挂在正文上时
         选区会漏掉引用头 —— 于是划选复制拿到纯正文、而操作条的「复制」给的是
         带引用头的完整原文，同一个气泡两条复制路径结果不一样。
         ⚠️ 不挂在气泡根上：根里还有「展开/复制」操作条和尖角，全选会把按钮文字也框进去。 -->
    <div ref="contentEl">
      <!-- 机器人正文：Markdown（输入已在 renderBotMessage 里消毒）。 -->
      <div
        v-if="isBot && (botMarkdown || msgId?.startsWith('botmsg-md-'))"
        ref="bodyEl"
        data-msg-body=""
        class="bot-message-body gosslan-selectable break-words"
        :style="{ wordBreak: 'break-word', ...clampStyle }"
        v-html="renderBotMessage(content, 'markdown')"
      ></div>
      <div
        v-else-if="isBot"
        ref="bodyEl"
        data-msg-body=""
        class="gosslan-selectable whitespace-pre-wrap break-words"
        :style="{ wordBreak: 'break-word', ...clampStyle }"
      >{{ content }}</div>
      <template v-else>
        <!-- 纯表情（1~3 枚、无文字）：放大成大表情，按 flex 排一行；alt 保留 [名字] 供复制/读屏。 -->
        <div
          v-if="largeEmoji"
          ref="bodyEl"
          data-msg-body=""
          data-large-emoji=""
          class="gosslan-selectable flex flex-nowrap items-center gap-x-1.5"
          :class="mine ? 'justify-end' : 'justify-start'"
        >
          <img
            v-for="(seg, i) in largeEmoji"
            :key="i"
            loading="lazy" decoding="async"
            :src="seg.url"
            :alt="seg.value"
            :title="seg.value"
            draggable="false"
            class="emoji-img emoji-img--large"
          />
        </div>
        <div
          v-else
          ref="bodyEl"
          data-msg-body=""
          class="gosslan-selectable whitespace-pre-wrap break-words"
          :style="{ wordBreak: 'break-word', ...clampStyle }"
        >
          <template v-for="(seg, i) in segments" :key="i">
            <MessageLinkText
              v-if="seg.kind === 'link'"
              :href="seg.href"
              :label="seg.value"
              @open="openLink"
            />
            <img
              loading="lazy" decoding="async"
              v-else-if="seg.kind === 'emoji'"
              :src="seg.url"
              :alt="seg.value"
              :title="seg.value"
              draggable="false"
              class="emoji-img"
            />
            <MentionToken
              v-else-if="seg.kind === 'mention' || seg.kind === 'mention-self'"
              :self="seg.kind === 'mention-self'"
              :foreground="mentionFg"
              :background="mentionBg"
            >{{ seg.value }}</MentionToken>
            <span v-else>{{ seg.value }}</span>
          </template>
        </div>
      </template>
    </div>
    <!-- 引用块不再画在气泡里：按用户 2026-09-21 的微信口径，它挂在**气泡外的正文下方**
         （见 MessageItem 的说明：点击=直接查看被引用内容，跳转在消息菜单里）。 -->
    <!-- 长文本操作条：高度固定，展开走独立 Modal，消息 DOM 不再变化 -->
    <div
      v-if="clamped"
      class="mt-1.5 flex items-center gap-2 border-t pt-1.5"
      :style="{ borderColor: 'var(--gosslan-divider)' }"
    >
      <button class="tap-safe text-meta opacity-70 transition hover:opacity-100" @click="emit('expand', content)">
        {{ t("common.expand") }}
      </button>
      <button
        class="tap-safe flex items-center gap-1 whitespace-nowrap text-meta transition"
        :class="copied ? 'opacity-100' : 'opacity-70 hover:opacity-100'"
        @click="emit('copy', content)"
      >
        <Icon name="check" v-if="copied" class="h-3 w-3" />
        <Icon name="copy" v-else class="h-3 w-3" />
        {{ copied ? t("common.copied") : t("common.copy") }}
      </button>
    </div>
    <!-- 普通文本：不显示悬停复制气泡（复制走右键菜单），避免干扰 -->
    <template v-if="!largeEmoji">
      <BubbleTail v-if="tail" :mine="mine" />
    </template>
  </div>
</template>
