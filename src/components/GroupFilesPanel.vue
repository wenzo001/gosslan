<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
/**
 * 群文件面板：把该群**全部**群文件汇总成一份清单（钉钉/飞书「群文件」的等价物）。
 *
 * 为什么需要它：群文件以前只能顺着聊天记录往回翻——一条 `gfile-` 消息滑上去就找不到了。
 * 而后端的 `group_files` 表本来就完整存着每个群文件的元数据（名称/大小/发送者/时间）
 * 与每个成员的投递状态，只是从来没有一个入口把它列出来。
 *
 * 数据来源：`list_group_files` 命令（读 `group_files` + `group_file_recipients` + 文件系统）。
 * ⚠️ 这张表**不随「删除聊天记录」清空**（同钉盘语义：群文件是群资产，不是聊天记录），
 *    所以本面板在清空聊天历史后依然完整。
 */
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useQuery, useQueryClient } from "@tanstack/vue-query";
import { api } from "@/api";
import { useAppStore } from "@/stores/useAppStore";
import { useMemberProfile } from "@/composables/useMemberProfile";
import BaseModal from "@/components/BaseModal.vue";
import { fmtConversationTime, fmtDateTime } from "@/utils/time";
import { formatBytes } from "@/utils/format";
import { FILE_KIND_ICON_NAMES, extBadgeLabel, fileKindOf, fileKindStyle } from "@/utils/fileKind";
import { openLocalFile, revealLocalFile, saveLocalFile } from "@/utils/localFile";
import { DropdownMenuItem } from "reka-ui";
import ContextMenu from "@/components/ContextMenu.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { detailText } from "@/composables/useErrorText";
import {
  groupFilesKey,
  invalidateGroupFiles,
} from "@/utils/groupFilesQuery";
import { groupFileCancelSide } from "@/utils/groupFileCancel";
import { groupFileActivityMatches } from "@/utils/groupFileActivity";
import { cancelOutcome, fileCancelKey } from "@/utils/cancelFeedback";
import { PANEL_QUERY_POLICY } from "@/utils/panelQuery";
import { createInitScope, type InitScope } from "@/utils/initScope";
import { usePathPresence } from "@/composables/usePathPresence";
import type { GroupFileEntry } from "@/types";

const props = defineProps<{ open: boolean; groupId: string | null }>();
const emit = defineEmits<{
  (e: "close"): void;
  /** 在聊天里定位这条文件消息（用户 2026-11-18）：父组件关面板并滚动高亮。 */
  (e: "locate", msgId: string): void;
}>();

const app = useAppStore();
const { memberProfile, myId } = useMemberProfile();

/**
 * J3-5（旅程走查 2026-11-20）：本机持有（local）的行要探测文件是否还在 ——
 * 「存储清理」删掉文件后，行仍挂着「本机可打开」，用户点开才吃一次系统报错。
 * 探测按 local_path 批量走后端 files_present；只对 local 行探测（其余状态本来
 * 就不在本机，无文件可探测）。missing 的行在元信息行显式标注，打开入口拦截。
 */
/**
 * 清单缓存交给 TanStack Query（见 utils/groupFilesQuery 的判据）：
 * · queryKey 按群分键 ⇒ 切群时 A 群的慢响应只会写回 A 群的缓存，不存在"回填进 B 群"；
 * · enabled 跟 open/groupId ⇒ 每次打开重拉（staleTime 0），关着时不打 IPC；
 * · 同一 key 的并发请求合并、失败重试、旧数据保留都是库的既有语义。
 */
const filesQuery = useQuery(
  computed(() => {
    // 在构建 options 时捕获群 id：即便 queryFn 延后执行，数据也只会写回它自己的 key。
    const gid = props.groupId;
    return {
      queryKey: groupFilesKey(gid ?? ""),
      queryFn: () => api.listGroupFiles(gid as string),
      enabled: props.open && !!gid,
      ...PANEL_QUERY_POLICY,
    };
  }),
);
const queryClient = useQueryClient();

const files = computed<GroupFileEntry[]>(() => filesQuery.data.value ?? []);
/**
 * ⚠️ 顺序是**语义**（2026-11-21 修复）：这两行必须在 `files` **之后**。
 * `usePathPresence` 内部是 `watch(..., {immediate:true})` —— 它在 setup 期**同步**
 * 读一次 `paths.value`，于是 `localPaths` 立刻求值、进而读 `files.value`。
 * 把这段放在 `files` 之前 ⇒ 命中 `const` 的暂时性死区，打开面板当场
 * `ReferenceError: Cannot access 'files' before initialization`。
 * `vue-tsc` 看不见闭包里的前向引用，`npm test` 也不挂载组件 —— 这条只能靠位置保证。
 */
const localPaths = computed(() =>
  files.value
    .filter((f) => f.local_state === "local" && f.local_path)
    .map((f) => f.local_path as string),
);
const { missing } = usePathPresence(localPaths);
function isMissing(f: GroupFileEntry): boolean {
  return f.local_state === "local" && !!f.local_path && missing.value.has(f.local_path);
}
/** 后端一次最多给 500 条（`GROUP_FILES_PANEL_LIMIT`）—— 达到上限就说明还有更早的。 */
const truncated = computed(() => files.value.length >= 500);
const loading = computed(
  () => !!props.groupId && (filesQuery.isPending.value || filesQuery.isFetching.value),
);
const failed = computed(() => filesQuery.isError.value);
const loadError = computed(() =>
  filesQuery.error.value
    ? detailText(filesQuery.error.value)
    : "",
);

/** 重试入口：失败后旧清单仍在（banner）或为空（StateBlock），两条都走同一次 refetch。 */
function load() {
  void filesQuery.refetch();
}

/**
 * 面板开着时跟随后端事件失效当前群（旧的实现只在重新打开时才知道状态变了）：
 * 文件落盘/失败/取消、新的 gfile- 消息、gfile- 送达回执。
 * 门控在 `open` 上：关着时没必要订阅；浏览器预览（无 Tauri）里 listen 会 reject，静默跳过。
 */
let activityScope: InitScope | null = null;

function stopActivityWatch() {
  activityScope?.dispose();
  activityScope = null;
}

watch(
  () => props.open && !!props.groupId,
  (active) => {
    stopActivityWatch();
    if (!active) return;
    const scope = createInitScope();
    activityScope = scope;
    api
      .onGroupFileActivity((event) => {
        const gid = props.groupId;
        if (groupFileActivityMatches(event, gid)) void invalidateGroupFiles(queryClient, gid);
      })
      .then((unlisten) => scope.onDispose(unlisten))
      .catch(() => {
        /* 非 Tauri 环境：面板仍可关闭重开刷新 */
      });
  },
  { immediate: true },
);
onBeforeUnmount(stopActivityWatch);

/** 每项的文件类型与配色 —— 与文件气泡同一套（utils/fileKind），保证同一种文件在
 *  列表和气泡里长得一样。 */
function kindIcon(name: string) {
  return FILE_KIND_ICON_NAMES[fileKindOf(name)];
}
/** 徽标配色只有一份实现（`utils/fileKind`）：此前与收藏页各抄了一遍 12% 混底。 */
function kindStyle(name: string) {
  return fileKindStyle(name, app.dark);
}
function extLabel(name: string) {
  return extBadgeLabel(name, t("common.file"));
}

/** 本机持有状态 → 可读文案。与 sender 无关：这是**我能不能打开它**。 */
const STATE_TEXT: Record<GroupFileEntry["local_state"], string> = {
  local: "group.files.stateLocal",
  receiving: "group.files.stateReceiving",
  remote: "group.files.stateRemote",
  failed: "group.files.stateFailed",
};

/** 发送者昵称。自己的文件也照常显示：面板里混着多人发的文件，逐行标出归属更好认。 */
function senderLabel(id: string): string {
  return memberProfile(id).name;
}

/**
 * 只有**别人发的**且本机没有的文件才谈得上「重新获取」。
 *
 * 自己发的文件本机没有被取到时，`request_content` 会以 `sender_id = 我自己`
 * 发起请求 —— 那是在向自己索要文件，没有任何端点会应答。所以自己的文件不提供该入口。
 */
function canRefetch(f: GroupFileEntry): boolean {
  return f.sender_id !== myId.value && (f.local_state === "remote" || f.local_state === "failed");
}

/** 我发出的文件显示「已送达 N/M」：群文件最常被追问的就是"大家都收到了吗"。 */
function deliveryText(f: GroupFileEntry): string | null {
  if (f.sender_id !== myId.value || f.total === 0) return null;
  return t("group.files.delivered", { n: f.delivered, total: f.total });
}

/** N6-3（2026-11-01 用户拍板）：群文件行右键 →「另存为」「打开所在目录」。
 *  两个动作都只对**本地已有那份文件**有意义 ⇒ 没有 `local_path` 的行不弹菜单（而不是给灰项：
 *  灰项会让人以为"点了没反应"，而这是群文件面板里最常见的误报来源）。 */
const ctx = ref<{ f: GroupFileEntry; x: number; y: number } | null>(null);

function onContextMenu(f: GroupFileEntry, e: MouseEvent) {
  if (!f.local_path) return;
  e.preventDefault();
  e.stopPropagation();
  // 键盘唤起时 clientX/Y 一起是 0 ⇒ 用行矩形定位（与消息行/好友行同款）。
  if (e.clientX === 0 && e.clientY === 0) {
    const rect = (e.currentTarget as HTMLElement | null)?.getBoundingClientRect();
    if (rect) {
      ctx.value = { f, x: rect.left + 24, y: rect.bottom - 4 };
      return;
    }
  }
  ctx.value = { f, x: e.clientX, y: e.clientY };
}

async function saveAs(f: GroupFileEntry) {
  ctx.value = null;
  if (!f.local_path) return;
  try {
    await saveLocalFile(f.local_path, f.name, `gfile-${f.transfer_id}`);
  } catch (e) {
    app.toastError(e, t("msg.saveFileFail"));
  }
}

async function revealInFolder(f: GroupFileEntry) {
  ctx.value = null;
  if (!f.local_path) return;
  // 平台差异（Android/iOS 没有"文件管理器定位"）统一在 utils/localFile，
  // 与消息气泡右键同一个出口 —— 两处各调一次插件就会各自踩一次移动端。
  try {
    await revealLocalFile(f.local_path);
  } catch (e) {
    app.toastError(e, t("msg.openFileFail"));
  }
}

async function openFile(f: GroupFileEntry) {
  if (!f.local_path) return;
  // J3-5：探测确认已被清理的行不再发起打开（后端报错是兜底，不是入口）——
  // 给一次明确说明，聊天里定位那条消息让用户重新获取。
  if (isMissing(f)) {
    app.toast(t("group.files.missingToast"), "info");
    return;
  }
  // 平台差异（Android 改走另存为）统一在 utils/localFile 里，与消息气泡同一条路径。
  try {
    // 群文件的 msg_id 恒为 `gfile-{transfer_id}`；后端据此回绑台账（SEC-01）。
    await openLocalFile(f.local_path, f.name, `gfile-${f.transfer_id}`);
  } catch (e) {
    app.toastError(e, t("msg.openFileFail"));
  }
}

/**
 * 未取到的文件：按 cid 向**原发送者**重新拉一份。
 *
 * 直接复用消息气泡既有的 `request_content`（ADR-0019「拥有即授权」）——
 * 群文件的 msg_id 恒为 `gfile-{transfer_id}`，因此面板只凭一行元数据就能构造出
 * 与气泡完全相同的请求，不需要为群文件另开一条重取路径。
 */
async function refetch(f: GroupFileEntry) {
  try {
    const ok = await api.requestContent(f.sender_id, `gfile-${f.transfer_id}`);
    app.toast(
      t(ok ? "group.files.refetching" : "group.files.refetchUnsupported"),
      ok ? "info" : "error",
    );
  } catch (e) {
    app.toastError(e, t("group.files.refetchFail"));
  }
}

/**
 * 独立取消入口（2026-11-03 用户拍板）：传输中的群文件行以前只能去聊天记录里翻那条
 * `gfile-` 消息右键气泡取消，面板里看着转圈没有任何出口（产品原则 1 的缺口）。
 * 两侧判据的唯一家在 `utils/groupFileCancel`；后端 `cancel_file_transfer` 本就两侧都接
 * （发送方整单 / 接收方本机停手），这里只负责下命令与把话说准 ——
 * 四分支文案与任务中心/气泡共用 `utils/cancelFeedback` 同一份映射。
 */
const cancellingId = ref<string | null>(null);

function cancelSide(f: GroupFileEntry) {
  return groupFileCancelSide(f, myId.value);
}

async function cancelGroupFile(f: GroupFileEntry) {
  const side = cancelSide(f);
  if (!side || cancellingId.value) return;
  cancellingId.value = f.transfer_id;
  try {
    const res = await api.cancelFileTransfer(f.transfer_id);
    const outcome = cancelOutcome(res);
    app.toast(
      t(fileCancelKey(outcome, side === "send")),
      outcome === "notified" ? "success" : "info",
    );
    const gid = props.groupId;
    if (gid) void invalidateGroupFiles(queryClient, gid);
  } catch (e) {
    app.toastError(e, t("msg.cancelSend.fail"));
  } finally {
    cancellingId.value = null;
  }
}

const totalSize = computed(() => files.value.reduce((s, f) => s + f.size, 0));

/** `t()` 的 key 是静态字面量，才能在字典里被静态检查到；因此用查表而不是拼 key。 */
function stateText(state: GroupFileEntry["local_state"]): string {
  return t(STATE_TEXT[state]);
}
</script>

<template>
  <BaseModal
    :open="open"
    :title="files.length ? t('group.files.titleCount', { n: files.length }) : t('group.files.title')"
    width="max-w-lg"
    @close="emit('close')"
  >
    <div class="space-y-3">
      <div v-if="files.length" class="text-meta text-[var(--gosslan-text-2)]">
        {{ t("group.files.totalSize", { n: files.length, size: formatBytes(totalSize) }) }}
      </div>

      <div v-if="failed && files.length > 0" class="flex items-center justify-between gap-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-warning-soft)] px-2.5 py-1.5 text-meta text-[var(--gosslan-text-2)]">
        <span class="min-w-0 truncate" :title="loadError">{{ t("group.files.loadFail") }}</span>
        <PrimaryBtn size="default" shrink @click="load()">
          <span class="inline-flex items-center gap-1">
            <Icon name="rotate-cw" class="h-3.5 w-3.5" aria-hidden="true" />
            {{ t("common.retry") }}
          </span>
        </PrimaryBtn>
      </div>

      <!-- 三态同一出口（`StateBlock` 的 compact 形态）：此前只有错误态走它，
           加载/空态各写一段内联 div —— 同一个弹窗里三套写法，改一处另两处就漂。 -->
      <StateBlock
        v-if="loading && files.length === 0"
        compact
        kind="loading"
        :title="t('group.files.loading')"
      />

      <StateBlock
        v-else-if="failed && files.length === 0"
        compact
        kind="error"
        :title="t('group.files.loadFail')"
        :detail="loadError"
        :retry-label="t('common.retry')"
        @retry="load()"
      />

      <StateBlock
        v-else-if="files.length === 0"
        compact
        kind="empty"
        :title="t('group.files.empty')"
      />

      <!-- 列表间距与对齐：
           · 外层 BaseModal 的 `.gosslan-scroll` 已经给了 16px 内容缩进，内层这层局部滚动
             用 `gosslan-scroll--flush` 归零横向缩进（否则清单会比标题/摘要多缩进 16px）；
           · 行用 `-mx-2.5` + `gosslan-scroll--bleed-x`（宽度 +20px）向左右**对称**外扩：
             图标左缘与标题/摘要同在 16px 基线上，hover 圆角块两侧各留 10px 呼吸边
             （只写 -mx 会让 OverlayScroll 根 width:100% 把右侧缩进去 10px）；
           · 右内距 `pr-1`（4px）不是笔误：尾部按钮 28px 热区里 16px 图标居中再内缩 6px，
             只有把热区右边再让出 6px，图标的**视觉**右缘才落在同一条 16px 基线上
             （左缘是 36px 实底图标块，右缘是 16px 线性图标，对齐的是墨迹不是热区）；
           · 行高 52px（py-2 + 36px 图标）对齐列表标准；行间距 4px（用户 2026-11-16 拍板）。 -->
      <OverlayScroll v-else class="gosslan-scroll gosslan-scroll--flush gosslan-scroll--bleed-x -mx-2.5 max-h-80 space-y-1 py-1">
        <div
          v-for="f in files"
          :key="f.transfer_id"
          class="flex items-center gap-3 rounded-[var(--gosslan-radius-md)] py-2 pl-2.5 pr-1 transition"
          :class="f.local_path ? 'cursor-pointer hover:bg-[var(--gosslan-hover)]' : ''"
          :role="f.local_path ? 'button' : undefined"
          :tabindex="f.local_path ? 0 : undefined"
          :title="f.local_path ? t('msg.clickToOpen') : undefined"
          @click="openFile(f)"
          @keydown.enter.prevent="openFile(f)"
          @keydown.space.prevent="openFile(f)"
          @contextmenu="onContextMenu(f, $event)"
        >
          <div
            class="flex h-9 w-9 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)]"
            :style="kindStyle(f.name)"
          >
            <Icon :name="kindIcon(f.name)" class="h-[18px] w-[18px]" />
          </div>

          <div class="min-w-0 flex-1">
            <div class="truncate text-body font-medium" :title="f.name">{{ f.name }}</div>
            <div class="mt-0.5 flex items-center gap-1 text-caption text-[var(--gosslan-text-2)]">
              <span>{{ extLabel(f.name) }}</span>
              <span>·</span>
              <span>{{ formatBytes(f.size) }}</span>
              <span>·</span>
              <span class="truncate" :title="senderLabel(f.sender_id)">{{ senderLabel(f.sender_id) }}</span>
              <!-- B6（2026-11-06）：时间缺失时 `fmtConversationTime` 返回空串，分隔点必须跟着一起消失，
                   否则行尾会留下悬空的「·」。 -->
              <template v-if="fmtConversationTime(f.created_at, t)">
                <span>·</span>
                <!-- 时间 = 这条文件在聊天记录里的时间；悬停给完整时刻，便于核对。 -->
                <span class="shrink-0" :title="fmtDateTime(f.created_at)">{{ fmtConversationTime(f.created_at, t) }}</span>
              </template>
              <template v-if="deliveryText(f)">
                <span>·</span>
                <span class="shrink-0">{{ deliveryText(f) }}</span>
              </template>
              <!-- J3-5：文件已被清理的行要明说，不能挂着「本机可打开」等用户点开才报错 -->
              <template v-if="isMissing(f)">
                <span>·</span>
                <span
                  class="shrink-0 text-[var(--gosslan-warning-text-ink)]"
                  :title="t('group.files.missingHint')"
                >{{ t("group.files.missing") }}</span>
              </template>
            </div>
          </div>

          <!-- 右侧状态：已在本机 / 传输中 / 未取到（可点重取）/ 失败 -->
          <span
            v-if="f.local_state !== 'local'"
            class="flex shrink-0 items-center gap-1 text-caption text-[var(--gosslan-text-2)]"
          >
            <Spinner v-if="f.local_state === 'receiving'" size-class="h-3 w-3" decorative />
            {{ stateText(f.local_state) }}
          </span>
          <!-- 在聊天中定位：群文件行的 msg_id 恒为 `gfile-{transfer_id}`（与消息同源）。 -->
          <button
            type="button"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
            :title="t('group.files.locate')" :aria-label="t('group.files.locate')"
            @click.stop="emit('locate', `gfile-${f.transfer_id}`)"
          >
            <Icon name="search" class="h-4 w-4" />
          </button>
          <button
            v-if="canRefetch(f)"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
            :title="t('group.files.refetch')"
            :aria-label="t('group.files.refetch')"
            @click.stop="refetch(f)"
          >
            <Icon name="rotate-cw" class="h-3.5 w-3.5" />
          </button>
          <!-- 取消入口只在「真有在途字节」的行上出现：判据见 utils/groupFileCancel。
               不给灰项 —— 已完成/未开始的行显示取消只会制造「点了没反应」的误报。 -->
          <button
            v-if="cancelSide(f)"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
            :title="t(cancelSide(f) === 'send' ? 'group.files.cancelSend' : 'group.files.cancelReceive')"
            :aria-label="t(cancelSide(f) === 'send' ? 'group.files.cancelSend' : 'group.files.cancelReceive')"
            :disabled="cancellingId === f.transfer_id"
            @click.stop="cancelGroupFile(f)"
          >
            <Icon name="ban" class="h-3.5 w-3.5" />
          </button>
        </div>
        <p v-if="truncated" class="px-2.5 py-2 text-caption text-[var(--gosslan-text-2)]">
          {{ t("group.files.truncated") }}
        </p>
      </OverlayScroll>
    </div>
    <!-- 右键菜单：整表一个实例，用 `ctx.f` 记住是那一行（与好友/会话列表同款） -->
    <ContextMenu v-if="ctx" :x="ctx.x" :y="ctx.y" @close="ctx = null">
      <DropdownMenuItem class="gosslan-menu-item" @select="saveAs(ctx.f)">
        <Icon name="download" class="h-3.5 w-3.5" />
        {{ t("favorite.saveAs") }}
      </DropdownMenuItem>
      <DropdownMenuItem class="gosslan-menu-item" @select="revealInFolder(ctx.f)">
        <Icon name="folder-open" class="h-3.5 w-3.5" />
        {{ t("common.revealInFolder") }}
      </DropdownMenuItem>
    </ContextMenu>

  </BaseModal>
</template>
