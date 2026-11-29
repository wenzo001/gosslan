<script setup lang="ts">
/**
 * 「@ 与链接」的统一渲染件（第二阶段 §9：同一份 @ 渲染要覆盖聊天**和任务**）。
 *
 * 语义**不在这里**：段怎么切、@ 到哪个人算「@到我」、显示成什么文案，全部单源在
 * `utils/linkify`（`mention` / `mention-self` 两个 kind）。本件只负责把这些段画出来，
 * 于是"再加一个显示任务描述的界面"不必重新实现一遍判定 —— 那正是 §6① 记的那类 bug
 * （同一个判断在两处各算一次，迟早分叉）。
 *
 * 样式走 `style.css` 里全局那两条 `.mention-token` / `.mention-token--self`。
 * ⚠️ 这里**不**按底色现算 @ 的文字色（聊天气泡那样做是因为它的底色逐条消息变，
 * 对比度会掉到 2.94；任务卡与任务详情的底色是固定的），别把两套做法混起来。
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { useAppStore } from "@/stores/useAppStore";
import { useMessageSegments } from "@/composables/useMessageSegments";
import MessageLinkText from "@/components/message/MessageLinkText.vue";
import MentionToken from "@/components/message/MentionToken.vue";
import { t } from "@/i18n";

const props = defineProps<{
  text: string;
  /** 群成员名列表：正文里的 @name 按此高亮（不传不高亮）。 */
  mentionNames?: string[];
  /** 查看者自己是谁（本机昵称 + 本地化标签）⇒ @到我自己 那一段换成「@你」并加重。 */
  selfMention?: { name: string; label: string; id?: string } | null;
  /** @ 的落点（#122）：传了才按身份判，不传按昵称兜底。 */
  mentionTargets?: { id: string; name: string; n: number }[] | null;
}>();

const app = useAppStore();

/** 与聊天气泡同一套两级切分，循环单源在 `composables/useMessageSegments`。 */
const segments = useMessageSegments(
  () => props.text,
  () => props,
);

async function openLink(href: string) {
  try {
    await openUrl(href);
  } catch (e) {
    app.toastError(e, t("msg.openLinkFail"));
  }
}
</script>

<template>
  <template v-for="(seg, i) in segments" :key="i">
    <MessageLinkText
      v-if="seg.kind === 'link'"
      :href="seg.href!"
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
    <MentionToken v-else-if="seg.kind === 'mention' || seg.kind === 'mention-self'" :self="seg.kind === 'mention-self'">
      {{ seg.value }}
    </MentionToken>
    <span v-else>{{ seg.value }}</span>
  </template>
</template>
