<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuPortal,
  ContextMenuRoot,
  ContextMenuTrigger,
} from "reka-ui";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { safeStorageBackend } from "../utils/safeStorage.ts";
import { EMOJIS, type EmojiDef } from "@/utils/emoji";
import {
  readEmojiUsage,
  pickerCells,
  withEmojiUse,
  writeEmojiUsage,
  type EmojiUsage,
} from "@/utils/emojiUsage";
import { dropStickerPreview, loadStickerPreview } from "@/utils/filePreview";
import { t } from "@/i18n";
import { api } from "@/api";
import type { StickerEntry } from "@/types";
import { canHover } from "@/utils/platform";

const props = withDefaults(
  defineProps<{ open: boolean; mode?: "compose" | "react" }>(),
  { mode: "compose" },
);
const emit = defineEmits<{
  (e: "select", displayName: string): void;
  (e: "send-sticker", stickerId: string): void;
  (e: "close"): void;
}>();

const COLS = 8;
const panelRef = ref<HTMLDivElement | null>(null);
let restoreFocusTo: HTMLElement | null = null;
const activeTab = ref<"all" | "custom">("all");
const storage = safeStorageBackend;
const usage = ref<EmojiUsage>(readEmojiUsage(storage));
const grid = computed(() => pickerCells(EMOJIS, usage.value));
const cells = computed(() => grid.value.items);
const stickers = ref<StickerEntry[]>([]);
const visibleCount = ref(48);
const visibleStickers = computed(() => stickers.value.slice(0, visibleCount.value));
const stickersLoading = ref(false);
const stickersError = ref("");
const stickerPreviewError = ref("");
const importing = ref(false);
const importTotal = ref(0);
const importDone = ref(0);
const stickerUrls = ref<Record<string, string>>({});
const menuOpen = ref<Record<string, boolean>>({});
let pressTimer: ReturnType<typeof setTimeout> | null = null;
let longPressFired = false;
let loadGeneration = 0;
let disposed = false;

function isFrequent(i: number): boolean {
  return i < grid.value.frequentCount;
}
function cellKey(e: EmojiDef, i: number): string {
  return `${isFrequent(i) ? "f" : "m"}:${e.file}`;
}
function labelOf(e: EmojiDef, i: number): string {
  return isFrequent(i) ? `${t("emoji.frequent")} · ${e.displayName}` : e.displayName;
}
function pick(e: EmojiDef) {
  usage.value = withEmojiUse(usage.value, e.displayName, Date.now());
  writeEmojiUsage(storage, usage.value);
  emit("select", e.displayName);
}

async function refreshStickerUrls() {
  const generation = loadGeneration;
  if (disposed) return;
  stickerPreviewError.value = "";
  const keep = new Set(stickers.value.map((s) => s.id));
  for (const id of Object.keys(stickerUrls.value)) {
    if (!keep.has(id)) {
      dropStickerPreview(id);
      delete stickerUrls.value[id];
      delete stickerAnimUrls.value[id];
    }
  }
  await Promise.all(
    visibleStickers.value.map(async (sticker) => {
      if (stickerUrls.value[sticker.id]) return;
      try {
        const preview = await loadStickerPreview(sticker.id, true, "image/png");
        if (!preview.url) {
          if (generation === loadGeneration && !disposed) {
            stickerPreviewError.value = t("sticker.previewFail");
          }
          return;
        }
        if (generation === loadGeneration && keep.has(sticker.id)) {
          stickerUrls.value[sticker.id] = preview.url;
        } else if (disposed || !stickers.value.some((row) => row.id === sticker.id)) {
          dropStickerPreview(sticker.id);
        }
      } catch {
        if (generation === loadGeneration && !disposed) {
          stickerPreviewError.value = t("sticker.previewFail");
        }
      }
    }),
  );
}

async function loadStickers() {
  const generation = ++loadGeneration;
  stickersLoading.value = true;
  stickersError.value = "";
  try {
    const rows = await api.listCustomStickers();
    if (generation !== loadGeneration) return;
    stickers.value = rows;
    visibleCount.value = 48;
  } catch (e) {
    if (generation === loadGeneration) stickersError.value = String(e);
  } finally {
    if (generation === loadGeneration) stickersLoading.value = false;
  }
  if (generation === loadGeneration && activeTab.value === "custom") void refreshStickerUrls();
}

watch(activeTab, (tab) => {
  if (tab === "custom") void refreshStickerUrls();
});

function pickSticker(sticker: StickerEntry) {
  if (longPressFired) {
    longPressFired = false;
    return;
  }
  emit("send-sticker", sticker.id);
}

const previewStickerId = ref<string | null>(null);
const previewSticker = computed(() => visibleStickers.value.find((s) => s.id === previewStickerId.value) ?? null);
const previewPos = ref({ left: 0, top: 0 });

/**
 * hover 预览用的**动画**副本（用户 2026-12-01：「自定义表情 gif hover 应该动起来」）。
 *
 * 列表里的 `stickerUrls` 是后端给的 **PNG 首帧缩略图**（`readStickerPreview(id, true)`，
 * 见 `utils/filePreview`）—— 它天生不会动。要动必须拿原图字节（`thumb=false`）并按
 * `sticker.mime` 建 blob，浏览器才会按 GIF/WebP 播放。
 *
 * 两段式：hover 时先用已有缩略图**立刻**占位，原图到了再替换 —— 不让用户盯着空白等 IO。
 * 拿不到原图就保持静态首帧（不报错、不影响挑选）。
 */
const stickerAnimUrls = ref<Record<string, string>>({});
/** 预览实际渲染的 src：有动画副本就动，没有就首帧。 */
const previewSrc = computed(() => {
  const s = previewSticker.value;
  if (!s) return undefined;
  return stickerAnimUrls.value[s.id] ?? stickerUrls.value[s.id];
});

function hideStickerPreview() {
  previewStickerId.value = null;
}

function showStickerPreview(event: MouseEvent, sticker: StickerEntry) {
  if (!canHover || !stickerUrls.value[sticker.id]) return;
  const rect = (event.currentTarget as HTMLElement | null)?.getBoundingClientRect();
  if (!rect) return;
  const size = 144;
  const gap = 8;
  const left = rect.right + gap + size <= window.innerWidth - gap
    ? rect.right + gap
    : Math.max(gap, rect.left - size - gap);
  const top = Math.min(Math.max(gap, rect.top), window.innerHeight - size - gap);
  previewPos.value = { left, top };
  previewStickerId.value = sticker.id;
  // 原图只在第一次 hover 时读一次（filePreview 里有缓存，`dropStickerPreview` 会一起清）。
  if (stickerAnimUrls.value[sticker.id]) return;
  void (async () => {
    try {
      const full = await loadStickerPreview(sticker.id, false, sticker.mime || "image/gif");
      if (!full.url) return;
      if (!stickers.value.some((s) => s.id === sticker.id)) return;
      stickerAnimUrls.value[sticker.id] = full.url;
    } catch {
      // 原图拿不到 ⇒ 保持首帧静态预览（能挑、能发，只是不动）。
    }
  })();
}

watch([() => props.open, activeTab], hideStickerPreview);

const importLabel = computed(() => {
  if (!importing.value) return t("sticker.import");
  return importTotal.value > 1
    ? t("sticker.importProgress", { done: importDone.value, total: importTotal.value })
    : t("sticker.importing");
});

/**
 * 批量导入：文件对话框一次可多选，逐个走同一套后端校验（格式 / 尺寸 / 去重都在 `import_sticker`）。
 * 串行而不是并发：每次导入都要抢同一条 SQLite 连接并写三份文件，并发只会互相排队；
 * 串行还能给出「已导入 n/总数」的真实进度。单张失败不打断整批，最后汇总一次。
 */
async function importSticker() {
  if (importing.value) return;
  importing.value = true;
  stickersError.value = "";
  importTotal.value = 0;
  importDone.value = 0;
  try {
    const picked = await openDialog({
      multiple: true,
      filters: [{ name: t("sticker.importFilter"), extensions: ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif"] }],
    });
    const paths = (Array.isArray(picked) ? picked : [picked])
      .filter((path): path is string => typeof path === "string" && path.length > 0);
    if (!paths.length) return;
    importTotal.value = paths.length;
    let imported = 0;
    let failed = 0;
    let firstError = "";
    for (const path of paths) {
      try {
        await api.importSticker(path);
        imported += 1;
      } catch (e) {
        failed += 1;
        if (!firstError) firstError = String(e);
      } finally {
        importDone.value += 1;
      }
    }
    // loadStickers 会先清错误再拉列表 ⇒ 汇总信息必须写在这之后。
    await loadStickers();
    if (failed > 0) {
      const summary = imported > 0
        ? t("sticker.importPartial", { done: imported, failed })
        : t("sticker.importFailed");
      stickersError.value = firstError ? `${summary} ${firstError}` : summary;
    }
  } catch (e) {
    stickersError.value = String(e);
  } finally {
    importing.value = false;
    importTotal.value = 0;
    importDone.value = 0;
  }
}

function startLongPress(event: PointerEvent, sticker: StickerEntry) {
  if (event.pointerType !== "touch") return;
  longPressFired = false;
  pressTimer = setTimeout(() => {
    longPressFired = true;
    menuOpen.value[sticker.id] = true;
  }, 550);
}
function clearLongPress() {
  if (pressTimer !== null) clearTimeout(pressTimer);
  pressTimer = null;
}
async function moveStickerToFront(id: string) {
  menuOpen.value[id] = false;
  try {
    await api.moveCustomStickerToFront(id);
    await loadStickers();
  } catch (e) {
    stickersError.value = String(e);
  }
}
async function deleteSticker(id: string) {
  menuOpen.value[id] = false;
  try {
    await api.deleteCustomSticker(id);
    dropStickerPreview(id);
    delete stickerUrls.value[id];
    await loadStickers();
  } catch (e) {
    stickersError.value = String(e);
  }
}

function buttons(): HTMLButtonElement[] {
  return Array.from(panelRef.value?.querySelectorAll<HTMLButtonElement>("button[data-emoji-cell]") ?? []);
}
function focusAt(list: HTMLButtonElement[], idx: number) {
  const at = Math.max(0, Math.min(list.length - 1, idx));
  list[at]?.focus();
  list[at]?.scrollIntoView({ block: "nearest" });
}
function onKey(e: KeyboardEvent) {
  const active = document.activeElement as HTMLElement | null;
  if (e.key === "Escape") {
    e.preventDefault();
    emit("close");
    return;
  }
  if (active?.hasAttribute("data-emoji-tab")) {
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      activeTab.value = activeTab.value === "all" ? "custom" : "all";
      void nextTick(() => {
        const tabs = panelRef.value?.querySelectorAll<HTMLButtonElement>("[data-emoji-tab]");
        tabs?.[activeTab.value === "all" ? 0 : 1]?.focus();
      });
      return;
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      void nextTick(() => focusAt(buttons(), 0));
      return;
    }
  }
  const list = buttons();
  if (!list.length) return;
  const cur = list.indexOf(document.activeElement as HTMLButtonElement);
  if (cur < 0) return;
  const step = ({ ArrowRight: 1, ArrowLeft: -1, ArrowDown: COLS, ArrowUp: -COLS } as Record<string, number>)[e.key];
  if (step === undefined) return;
  e.preventDefault();
  focusAt(list, cur + step);
}

watch(
  () => props.open,
  async (open) => {
    if (open) {
      restoreFocusTo = document.activeElement as HTMLElement | null;
      activeTab.value = "all";
      if (props.mode === "compose") void loadStickers();
      await nextTick();
      focusAt(buttons(), 0);
    } else if (restoreFocusTo) {
      restoreFocusTo.focus?.();
      restoreFocusTo = null;
    }
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  clearLongPress();
  hideStickerPreview();
  disposed = true;
  loadGeneration += 1;
  for (const id of Object.keys(stickerUrls.value)) dropStickerPreview(id);
  stickerUrls.value = {};
});
</script>

<template>
  <div
    v-if="open"
    ref="panelRef"
    data-emoji-panel
    class="gosslan-pop-clamp gosslan-emoji-panel surface-float w-[min(360px,calc(100vw-2rem))] select-none rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] shadow-[var(--gosslan-surface-float-shadow)]"
    role="dialog"
    :aria-label="t('chat.composer.emoji')"
    tabindex="-1"
    @click.stop
    @keydown="onKey"
  >
    <!-- 页签用「轨道 + 滑块」的分段控件形态（与设置页 SegmentedControl 同一视觉语言），
         不再用横贯面板的 border-b：那条线会从圆角边一路切到另一侧，和浮层外壳的圆角、
         主体网格的留白都不在同一个节奏里（用户 2026-11-30：「那条线……不和谐」）。
         轨道底色用 bg（比浮层表面低一档），激活块回到 surface-float + shadow-sm ⇒
         亮暗两档都只靠"表面高一档"表达选中，不额外引入第二种强调色。 -->
    <div v-if="mode === 'compose'" class="px-2 pt-2" role="tablist">
      <div class="flex items-center gap-1 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-bg)] p-0.5">
        <button
          data-emoji-tab
          class="tap-safe flex flex-1 items-center justify-center rounded-[var(--gosslan-radius-sm)] px-3 py-1.5 text-caption transition-colors"
          :class="activeTab === 'all'
            ? 'bg-[var(--gosslan-surface-float)] font-medium text-[var(--gosslan-text)] shadow-sm'
            : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          role="tab"
          :aria-selected="activeTab === 'all'"
          @click="activeTab = 'all'"
        >
          {{ t("emoji.all") }}
        </button>
        <button
          data-emoji-tab
          class="tap-safe flex flex-1 items-center justify-center rounded-[var(--gosslan-radius-sm)] px-3 py-1.5 text-caption transition-colors"
          :class="activeTab === 'custom'
            ? 'bg-[var(--gosslan-surface-float)] font-medium text-[var(--gosslan-text)] shadow-sm'
            : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          role="tab"
          :aria-selected="activeTab === 'custom'"
          @click="activeTab = 'custom'"
        >
          {{ t("sticker.title") }}
        </button>
      </div>
    </div>

    <OverlayScroll
      size="thin"
      class="my-1.5 pr-[var(--gosslan-os-lane)]"
      :style="{ height: 'min(300px, calc(100dvh - var(--gosslan-pop-edge) * 2 - 18px))' }"
    >
      <div v-if="activeTab === 'all'" class="grid grid-cols-8 content-start gap-2.5 p-2">
        <div
          v-if="grid.frequentCount"
          class="col-span-8 px-0.5 pb-0.5 text-caption leading-none text-[var(--gosslan-text-2)]"
        >
          {{ t("emoji.frequent") }}
        </div>
        <template v-for="(e, i) in cells" :key="cellKey(e, i)">
          <div
            v-if="i === grid.frequentCount"
            data-emoji-all-title
            class="col-span-8 px-0.5 pt-1 text-caption leading-none text-[var(--gosslan-text-2)]"
          >
            {{ t("emoji.all") }}
          </div>
          <button
            data-emoji-cell
            class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-xs)] transition hover:bg-[var(--gosslan-hover)]"
            :class="isFrequent(i) ? 'bg-[var(--gosslan-primary-light)]' : ''"
            :data-emoji-freq="isFrequent(i) ? '1' : undefined"
            :title="labelOf(e, i)"
            :aria-label="labelOf(e, i)"
            @click="pick(e)"
          >
            <img :src="e.url" :alt="e.name" loading="lazy" decoding="async" class="h-full w-full object-contain" draggable="false" />
          </button>
        </template>
      </div>

      <div v-else class="p-2">
        <div class="mb-2 flex items-center justify-between gap-2">
          <span class="min-w-0 truncate text-caption text-[var(--gosslan-text-2)]" :title="t('sticker.orderHint')">{{ t("sticker.orderHint") }}</span>
          <button
            class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-hover)] px-3 py-1.5 text-caption text-[var(--gosslan-text)] transition-colors disabled:opacity-60"
            :disabled="importing"
            :aria-busy="importing ? 'true' : undefined"
            @click="importSticker"
          >
            {{ importLabel }}
          </button>
        </div>
        <div v-if="stickerPreviewError" class="mb-2 flex items-center justify-between gap-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-hover)] px-3 py-2 text-caption text-[var(--gosslan-danger)]">
          <span>{{ stickerPreviewError }}</span>
          <button class="tap-safe shrink-0 rounded-[var(--gosslan-radius-xs)] px-2 py-1 text-[var(--gosslan-text)]" @click="refreshStickerUrls">{{ t("common.retry") }}</button>
        </div>
        <div v-if="stickersLoading" class="py-8 text-center text-caption text-[var(--gosslan-text-2)]">{{ t("common.loading") }}</div>
        <div v-else-if="stickersError" class="py-6 text-center text-caption text-[var(--gosslan-danger)]">{{ stickersError }}</div>
        <div v-else-if="!stickers.length" class="py-8 text-center text-caption text-[var(--gosslan-text-2)]">{{ t("sticker.empty") }}</div>
        <template v-else>
          <div class="grid grid-cols-8 content-start gap-2.5">
            <ContextMenuRoot
              v-for="sticker in visibleStickers"
              :key="sticker.id"
              v-model:open="menuOpen[sticker.id]"
            >
              <ContextMenuTrigger as-child>
                <button
                  data-emoji-cell
                  class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-xs)] transition hover:bg-[var(--gosslan-hover)]"
                  :title="previewStickerId === sticker.id ? undefined : sticker.name"
                  :aria-label="sticker.name"
                  @click="pickSticker(sticker)"
                  @mouseenter="showStickerPreview($event, sticker)"
                  @mouseleave="hideStickerPreview"
                  @contextmenu="hideStickerPreview"
                  @pointerdown="startLongPress($event, sticker)"
                  @pointerup="clearLongPress"
                  @pointercancel="clearLongPress"
                  @pointerleave="clearLongPress"
                >
                  <img v-if="stickerUrls[sticker.id]" :src="stickerUrls[sticker.id]" alt="" loading="lazy" decoding="async" class="h-full w-full object-contain" draggable="false" />
                  <span v-else class="gosslan-skeleton-in h-full w-full rounded-[var(--gosslan-radius-xs)]" />
                </button>
              </ContextMenuTrigger>
              <ContextMenuPortal>
                <ContextMenuContent class="gosslan-pop-clamp surface-float z-[80] min-w-40 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] p-1 shadow-[var(--gosslan-surface-float-shadow)]">
                  <ContextMenuItem class="rounded-[var(--gosslan-radius-sm)] px-3 py-2 text-caption text-[var(--gosslan-text)] data-[highlighted]:bg-[var(--gosslan-hover)]" @select="moveStickerToFront(sticker.id)">
                    {{ t("sticker.moveFront") }}
                  </ContextMenuItem>
                  <ContextMenuItem class="rounded-[var(--gosslan-radius-sm)] px-3 py-2 text-caption text-[var(--gosslan-danger)] data-[highlighted]:bg-[var(--gosslan-hover)]" @select="deleteSticker(sticker.id)">
                    {{ t("sticker.delete") }}
                  </ContextMenuItem>
                </ContextMenuContent>
              </ContextMenuPortal>
            </ContextMenuRoot>
          </div>
          <button
            v-if="visibleCount < stickers.length"
            class="tap-safe mt-2 w-full rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-hover)] px-3 py-2 text-caption text-[var(--gosslan-text)]"
            @click="visibleCount += 48; refreshStickerUrls()"
          >
            {{ t("sticker.loadMore") }}
          </button>
        </template>
      </div>
    </OverlayScroll>
  </div>
  <Teleport to="body">
    <div
      v-if="previewSticker && stickerUrls[previewSticker.id]"
      data-sticker-preview
      :data-sticker-preview-id="previewSticker.id"
      class="surface-float pointer-events-none fixed z-[80] flex h-36 w-36 items-center justify-center rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-2 shadow-[var(--gosslan-surface-float-shadow)]"
      :style="{ left: `${previewPos.left}px`, top: `${previewPos.top}px` }"
      aria-hidden="true"
    >
      <img :src="previewSrc" alt="" class="h-full w-full object-contain" draggable="false" />
    </div>
  </Teleport>
</template>
