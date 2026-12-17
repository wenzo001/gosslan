/**
 * 全局图片预览的**唯一状态源**（用户 2026-09-24 #40：看图要做成一个公共能力）。
 *
 * ## 为什么不是"每个面板各挂一个 `<ImageLightbox>`"
 * 原先有**四份**实例（会话、任务看板、任务详情、合并转发卡片），各自持有自己的
 * `images/index/open`。这带来两类一直存在的东西：
 * - **能力不一致**：同一件"看图"在不同入口的表现取决于那个面板有没有把数组传全
 *   （会话里是"整屏上下文循环"，任务里只有"这一条任务的几张图"，本来就该是同一个契约）；
 * - **加一个入口就得再抄一遍**：合并卡片那份还额外处理过"objectURL 在组件卸载后被回收"
 *   —— 那份知识锁在那个组件里，别处复用不到。
 *
 * 现在契约是 `{ items, startIndex, source }` 一次调用，实现只有 `ImageLightbox` 一份。
 * **桌面端**把同一份状态投递给**全局唯一的独立预览窗口**（用户 2026-11-06："窗实例只有一个，
 * 已经打开过一个，点了其他图片就替换内容"）；**移动端**没有多窗口能力，继续走应用内覆盖层
 * ——两端共用同一个 `ImageLightbox`，只是宿主不同。
 * `inWindow` 为真时主文档那份覆盖层让位（见 `ResponsiveLayout` 的 `:open`）。
 *
 * ## `source` 为什么必须留
 * 预览浮层不再长在来源面板里，来源面板关闭时**不能无条件关掉预览**
 * （否则"从任务详情点开图、再把详情关掉"会把图一起弄没），
 * 但也不能放着不管 —— 所以按来源标记关闭：只有"这份相册就是它给的"才收。
 */
import { defineStore } from "pinia";
import { ref } from "vue";
import { useAuxWindowFailureReport } from "@/composables/useAuxWindowFailureReport";
import { isAuxWindowCreateFailure } from "@/utils/auxWindowFailure";
import { useAppStore } from "@/stores/useAppStore";
import { isMobilePlatform } from "@/utils/platform";
import { api } from "@/api";
import { t } from "@/i18n";
import { takeImageOrigin, type ImageRect } from "@/utils/imageZoom";
import { raceWithTimeout, WINDOW_LAUNCH_TIMEOUT_MS } from "@/utils/windowLaunch";
import type { PreviewImage } from "@/types";

/** 线格式与渲染入参是同一个类型（放在 `@/types`：api 与 store 都要用，别互相 import）。 */
export type { PreviewImage } from "@/types";

/**
 * 关闭后抑制「同源立刻重开」的冷却窗（用户 2026-11-11 生产实报：单人聊天点图预览，
 * 关了又弹开、关好几次才好）。
 *
 * 根因不在某一条事件，而在**关闭是异步的**：`requestClose` 先播 FLIP 把大图精确缩回
 * 缩略图矩形、停留 60ms 才 `emit("close")`，遮罩退场后焦点又归还到那个 `tabindex=0`
 * 的缩略图外框（`MessageImageBubble` 的 `@click` 与 `@keydown.enter/.space` 共用一个
 * 无守卫的 `onFrameClick`）。于是遮罩刚抬起、落在原图坐标的一次 click / 按键就会
 * 原样再开一次。所有重开都必经 `openGallery` 这一个入口 ⇒ 在这里对「刚关掉的同一来源」
 * 设一段冷却即可斩断全部重触发路径（合成点击、焦点归还后的按键都覆盖）。
 * 取值略大于收场动画（FLIP≈200ms + 停留 60ms + 退场≈100ms）；只认同来源，
 * 关掉 A 立刻点 B 不受影响，冷却过后再点同一张也照常打开。
 */
const REOPEN_GUARD_MS = 400;

/**
 * 这份相册能不能交给独立预览窗口：**每个条目都可寻址**（`msgId` / `cid`），
 * 或者带一个**自包含**的 `data:` URL。
 *
 * `blob:` objectURL 是唯一要挡住的形状 —— 它只在发起它的那个文档里有效，
 * 拿到另一个文档去 `<img src>` 就是破图。判不了"取不取得到"就别硬传。
 */
export function deliverableToWindow(items: PreviewImage[]): boolean {
  return items.every(
    (it) => !!it.msgId || !!it.cid || !!it.favoriteId || (it.dataSrc ?? "").startsWith("data:"),
  );
}

export const useImagePreviewStore = defineStore("imagePreview", () => {
  const app = useAppStore();
  /** 独立预览窗口建不出来时的统一上报（人话 + 立即重启）；覆盖层降级照旧。 */
  const reportAuxFailure = useAuxWindowFailureReport();
  const images = ref<PreviewImage[]>([]);
  const index = ref(0);
  const open = ref(false);
  /** 这份相册是谁给的（`conv:<id>` / `task:<todoId>` / `merge:<msgId>`）。 */
  const source = ref<string | null>(null);
  /** 当前内容是否由**独立预览窗口**显示（桌面端）。壳层那份覆盖层据此让位。 */
  const inWindow = ref(false);
  /**
   * 这次打开是从哪张缩略图点出来的（client 坐标矩形；拿不到就是 null）。
   * 覆盖层据此把图片从原图位置放大展开 / 关闭时缩回；键盘/菜单打开时拿不到就居中放大。
   * 独立窗口用不到它（窗口自己开局就是一张大图），但覆盖层路径必须留着。
   */
  const origin = ref<ImageRect | null>(null);
  /**
   * 本文档里到底有没有那份覆盖层（由壳层挂载时置真、卸载时清）。
   *
   * 为什么要一个显式标记而不是"看是不是主窗口"：**预览窗口自己那个文档**没有覆盖层
   * （它就是消费者），将来新增的文档也未必挂 —— 按 label 猜迟早猜错。
   * 于是"投递被预览窗口拒绝"（超出条数/字节上限、窗口建不出来）在两种文档里结局不同：
   * 挂了覆盖层的（主窗口 / 群任务窗口）退回覆盖层 ⇒ 用户照样看到图；
   * 没挂的 ⇒ 屏幕上什么都没有。
   * 不认这一半的话，后果不只是"点了没反应"：状态里会留着 `open = true`，
   * 任务详情据此认为"预览正开着"，于是下一次点遮罩只吃掉"关预览"、**弹窗关不掉**
   * —— 一个从没显示出来的预览把界面锁住（这正是 `onDialogClose` 那段注释里
   * 用来保护用户的机制，反过来变成了陷阱）。
   */
  const overlayMounted = ref(false);

  /** 最近一次关闭的时刻与来源：`openGallery` 据此抑制收场回声式的同源重开。 */
  let lastClosedAt = 0;
  let lastClosedSource: string | null = null;

  /**
   * 打开相册。`items` 为空**什么都不做** —— 调用方不必各自判空
   * （"点了没反应"比弹一个空白看图器好，也不该把空数组塞进状态里让别处读到）。
   * 下标越界一律夹到范围内：越界说明调用点已经把顺序算错了，静默夹住比跳到不存在的图好。
   */
  function openGallery(items: PreviewImage[], startIndex = 0, from: string | null = null) {
    if (items.length === 0) return;
    // 刚关掉同一来源 ⇒ 冷却窗内的重开是收场动画/焦点归还触发的回声，不是用户意图（见 REOPEN_GUARD_MS）。
    if (from === lastClosedSource && performance.now() - lastClosedAt < REOPEN_GUARD_MS) return;
    const at = Math.min(Math.max(startIndex, 0), items.length - 1);
    images.value = items;
    index.value = at;
    source.value = from;
    open.value = true;
    // 必须在 `open` 之前取：缩略图的 pointerdown 记忆是一次性的，别让它漏到下一次打开。
    origin.value = takeImageOrigin();
    // 桌面端 + 每个条目都可跨文档寻址 ⇒ 交给那扇**全局唯一**的预览窗口（用户 #40：
    // "不同界面查看图片会替换里面的内容"）。两种情况宁可留在覆盖层也不递过去：
    //  - 移动平台没有独立窗口（那条命令只有桌面实现）；
    //  - 带 `blob:` objectURL 的相册跨文档一定是破图（见 `deliverableToWindow`）。
    // ⚠️ 这里必须按**平台身份**（`isMobilePlatform`）判，不能用 `app.isMobile`：
    // 后者还会在桌面窄窗（≤767px）命中移动布局，导致同一台电脑上窗口一大就走独立
    // 预览窗、一小又退回覆盖层（最大化/还原时间窗口就变宿主）。
    // 投递被拒（超出上限、窗口建不出来）同样退回覆盖层 ——
    // 用户点了就必须看到图，而不是"什么都没发生"。
    if (isMobilePlatform || !deliverableToWindow(items)) {
      inWindow.value = false;
      return;
    }
    inWindow.value = true;
    // 超时兜底（2026-11-19 review 补）：IPC 永不 settle 时 .catch 不触发，inWindow 卡 true
    // ⇒ 主文档覆盖层一直让位，窗口又没出来 = 用户点图"什么都没发生"。超时按失败恢复。
    raceWithTimeout(api.openImagePreview(items, at), WINDOW_LAUNCH_TIMEOUT_MS, {
      set: (fn, ms) => window.setTimeout(fn, ms),
      clear: (id) => window.clearTimeout(id as number),
    }).catch((e) => {
      inWindow.value = false;
      if (isAuxWindowCreateFailure(e)) {
        // 渲染环境残留：覆盖层照旧接管（用户点了就必须看到图），但要说清为什么
        // 这次不是独立窗口，并给一个"立即重启"。
        if (!overlayMounted.value) close();
        reportAuxFailure(e, t("preview.unavailable"));
        return;
      }
      // 本文档没有那份覆盖层可退（例如预览窗口自己那个文档）⇒ 收起状态 + 说一声，
      // 而不是留着 open=true：那会让任务详情以为"预览开着"，下一次点遮罩只吃掉
      // "关预览"，一个从没显示出来的预览就把弹窗锁住了。
      if (!overlayMounted.value) {
        close();
        app.toast(t("preview.unavailable"), "error");
      }
    });
  }

  function setIndex(i: number) {
    if (i >= 0 && i < images.value.length) index.value = i;
  }

  function close() {
    // 先记下"这份内容现在归窗口显示"再清：`inWindow` 清掉之后就没法判断
    // 那扇窗还在不在，也就发不出关窗 IPC 了。
    const wasInWindow = inWindow.value;
    resetState();
    if (wasInWindow) {
      // **只清本文档的状态是关不掉真窗口的**（预览内容在另一个 WebView）：
      // 切会话后那扇窗会继续显示上一个会话的图。关窗由后端执行，销毁回声
      // `preview-closed` 再让各文档回收状态（见下面的订阅）。
      void api.closeImagePreview().catch(() => {
        // 窗口可能已经被用户先关掉（那条回声也会清状态）；关窗失败不把状态改回去。
      });
    }
  }

  /**
   * **只回收状态**，不发任何 IPC。
   *
   * 两个调用点：
   * 1. `close()`（`inWindow` 为真时会另外发一条 `close_image_preview`）；
   * 2. 「预览窗已被销毁」的回声 —— 窗口已经没了，这里**绝不能**再关窗，
   *    否则就是关 → 回声 → 关的回环。
   *
   * 这个函数是"用户亲手关窗"时唯一把 `open` 收回来的地方。不收的话，下一次点遮罩
   * 只会吃掉"关预览"、弹窗关不掉（要按两次），而且切会话后窗里还挂着上一份相册。
   */
  function resetState() {
    // 先记下「刚关掉的是哪个来源」再清：openGallery 的冷却守卫要拿它比对（清掉后就没了）。
    lastClosedSource = source.value;
    lastClosedAt = performance.now();
    open.value = false;
    source.value = null;
    images.value = [];
    index.value = 0;
    origin.value = null;
    inWindow.value = false;
  }

  /**
   * 预览窗销毁的回声（用户点 ✕ / ⌘W，或 `close()` 那条命令生效）。
   *
   * Rust 侧是**广播**而不是只发给 main：群任务窗口（`GroupTodosWindow`）也挂了这份
   * store，只发 main 的话那边的状态同样会残留（同样的"要按两次"）。
   */
  void api
    .onImagePreviewClosed(() => resetState())
    .catch(() => {
      /* 订阅失败只影响"用户亲手关窗后状态回收"；下一次打开会整体覆盖 */
    });

  /** 来源页关闭：只有这份相册确实是它给的才收起预览。 */
  function closeIfFrom(from: string) {
    if (source.value === from) close();
  }

  return {
    images,
    index,
    open,
    source,
    origin,
    inWindow,
    overlayMounted,
    openGallery,
    setIndex,
    close,
    closeIfFrom,
  };
});
