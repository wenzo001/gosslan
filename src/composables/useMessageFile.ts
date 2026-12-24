import { t as $t } from "@/i18n";
import { computed, onScopeDispose, ref, toValue, watch, type MaybeRefOrGetter } from "vue";
import {
  NO_PROGRESS_TIMEOUT_MS,
  progressAdvanced,
  progressHasStalled,
} from "@/utils/transferProgressWatch";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { api } from "@/api";
import { loadThumbPreview } from "@/utils/filePreview";
import { displayPathFor, parseFileMeta, sanitizeDisplayName } from "@/utils/fileMeta";
import { openLocalFile, revealLocalFile, saveLocalFile } from "@/utils/localFile";
import { PREVIEW_FAILURE_KEYS, shouldProbePresence } from "@/utils/mediaAvailability";
import { isAndroid, isIOS } from "@/utils/platform";
import {
  transferDisplayKind,
  transferShowsProgress,
  transferStatusTextKey,
  transferStatusTone,
} from "@/utils/transferState";
import { codeNeedsClamp } from "@/utils/previewMetrics";
import type { FileMeta, MessageRecord } from "@/types";

export type { FileMeta };

/** 文件消息的 msg_id 与 transfer_id 的映射：单聊 "file-{id}"，群文件 "gfile-{id}"。 */
function transferIdOf(msgId: string): string | null {
  if (msgId.startsWith("file-")) return msgId.slice(5);
  if (msgId.startsWith("gfile-")) return msgId.slice(6);
  return null;
}

/**
 * 文件/附件消息的派生状态：元信息、传输进度、本地预览、打开与另存。
 */
export function useMessageFile(
  message: MaybeRefOrGetter<MessageRecord>,
  sendState: MaybeRefOrGetter<string>,
) {
  const app = useAppStore();
  const chat = useChatStore();
  const msg = computed(() => toValue(message));

  const transfer = computed(() => {
    const id = transferIdOf(msg.value.msg_id);
    return id ? (chat.transfers.find((t) => t.id === id) ?? null) : null;
  });

  /** 乐观上屏的文件/图片气泡可能缺 size/path，用传输记录补齐。 */
  const fileMeta = computed<FileMeta | null>(() => {
    if (msg.value.kind !== "file" && msg.value.kind !== "image") return null;
    // 载荷解析走**唯一一份** `utils/fileMeta`（引用块也用同一份，见那里的说明）
    const raw = parseFileMeta(msg.value.content);
    if (!raw) return null;
    const t = transfer.value;
    return {
      // 载荷名已由 parseFileMeta 清洗；传输台账名（旧行/接收名）同样要过读取侧收口。
      name: raw.name || sanitizeDisplayName(t?.name ?? "") || $t("common.file"),
      // 台账路径优先（SEC-01）：收到文件的真实落盘位置只在 `file_transfers.path` 里，
      // 载荷里的 `path` 是**对端**写的。台账未到时**只有本机发出的消息**能用载荷路径
      // （那条是本机用户在对话框里选的），对端消息一律置空 —— 否则「另存为 / 转发」
      // 会拿对端指定的路径去读/发本机任意文件。判定唯一份在 `displayPathFor`。
      path: displayPathFor(
        t?.path,
        raw.path,
        msg.value.sender_id === app.device?.device_id,
      ),
      size: raw.size || t?.size || 0,
      subtype: raw.subtype || (msg.value.kind === "image" ? "image" : "file"),
      sha256: raw.sha256,
      // 真实像素尺寸必须原样透传：漏了这一行，估算按 117 预留而气泡仍按 288 骨架，
      // 加载完成就变成一次 171px 的纠正（2026-10-26 实测 4 次改高 / 348px 位移）。
      w: raw.w,
      h: raw.h,
    };
  });

  /** 只有 active 才画活动进度；终态与等待态交出 null，界面上不再留任何"还在传"的暗示。 */
  const fileProgress = computed(() => {
    const t = transfer.value;
    if (!t || !transferShowsProgress(t.status)) return null;
    return t.progress;
  });

  /* ---------------- 前端自己的"没有进展"观察（审计 D-27，判定在 utils/transferProgressWatch） ----------------
     每行一个计时器，而且**只在进度条还在画的时候**跑：进度交出 null（终态/等待态）就立刻收掉，
     行被虚拟列表回收时由 `onScopeDispose` 兜底。刻意不开全局轮询 —— 那是"没人看也在扫"，
     而这件事只在"用户正盯着这一行"时才需要答案。 */
  const lastProgressChangeAt = ref(0);
  const progressStalledByClient = ref(false);
  let progressWatchTimer: ReturnType<typeof setInterval> | null = null;

  function stopProgressWatch() {
    if (progressWatchTimer !== null) {
      clearInterval(progressWatchTimer);
      progressWatchTimer = null;
    }
  }

  watch(
    fileProgress,
    (next, prev) => {
      if (next === null) {
        // 不画进度了（终态、等待态、或记录被换掉）：观察收回，留一个空转计时器没有意义。
        stopProgressWatch();
        lastProgressChangeAt.value = 0;
        progressStalledByClient.value = false;
        return;
      }
      // 第一个读数起表；此后**只有值真的变了**才重置 ——
      // 后端重发同一个百分比不算进展（否则判据会被永远按住）。
      if (progressAdvanced(prev ?? null, next) || lastProgressChangeAt.value === 0) {
        lastProgressChangeAt.value = Date.now();
        progressStalledByClient.value = false;
      }
      if (progressWatchTimer === null) {
        progressWatchTimer = setInterval(() => {
          progressStalledByClient.value = progressHasStalled(
            Date.now(),
            lastProgressChangeAt.value,
          );
        }, 5_000);
      }
    },
    { immediate: true },
  );

  onScopeDispose(stopProgressWatch);
  const fileStatusText = computed(() => {
    const t = transfer.value;
    if (!t) return null;
    // 停滞原因优先：进度条冻住时，用户得知道是网络卡住还是在排队（后端按 writer 实发判定）。
    if (chat.isTransferStalled(t.id) && transferDisplayKind(t.status) !== "done") {
      return chat.transferStallReason(t.id) ?? $t("send.stalled");
    }
    // 后端没说停滞、可这一行已经 `NO_PROGRESS_TIMEOUT_MS` 一个字节都没动过 ——
    // 那正是"常驻 worker 静默死亡、连 `file-stalled` 都没人来发"那一格（审计 R-05 / D-27）。
    // 界面上原来是一条**永远停在 84% 的进度条**：不报错、不动、只能重启应用。
    // 现在把沉默换成一句话（判定与阈值的家在 `utils/transferProgressWatch`）。
    if (progressStalledByClient.value) {
      return $t("send.noProgress", { secs: Math.round(NO_PROGRESS_TIMEOUT_MS / 1000) });
    }
    if (transferShowsProgress(t.status)) {
      const pct = Math.round((t.progress ?? 0) * 100);
      // J3-1（旅程走查 2026-11-20）：后端对 Offer 回过 ResumeFrom ⇒ 这次接收是**续传**
      // （从 .part/内存前缀接着收）。文案换「续传中」，用户终于分得清「重收」与「续传」
      // —— 旧行为里两者视觉全同，"传到 90% 又从头开始"的旧伤让人无从判断。
      if (t.direction === "receive" && chat.isTransferResumed(t.id)) {
        return $t("send.resumingPct", { pct });
      }
      return t.direction === "send" ? $t("send.sendingPct", { pct }) : $t("send.receivingPct", { pct });
    }
    const key = transferStatusTextKey(t.status);
    return key ? $t(key) : null;
  });

  /**
   * 状态行的视觉档位（10-22 审计 D-4：停滞与失败原来只差一行同色小字）。
   *
   * "没在动"有两个来源，都要算进来：后端按 writer 实发报的停滞，和前端自己那条 60s 无进展观察。
   * **分类本身不在这里重写** —— 交给 `utils/transferState` 那一份（加一态只改 `STATUS_KINDS`）。
   */
  const fileStatusTone = computed(() => {
    const t = transfer.value;
    if (!t) return "muted" as const;
    const notMoving =
      (chat.isTransferStalled(t.id) && transferDisplayKind(t.status) !== "done") ||
      progressStalledByClient.value;
    return transferStatusTone(t.status, { notProgressing: notMoving });
  });

  const attachmentUrl = ref<string | null>(null);
  const previewNote = ref<string | null>(null);
  /**
   * 本地媒体已被「存储清理」删除。
   * 用于把"坏图/打不开"换成明确的「已被清理」提示——否则用户会以为是对端发来的
   * 文件本身有问题，而不是本机为了腾空间删掉了它。
   * 只有后端能**确定**文件已删除时才为真（见 `api.mediaPresent` 的语义）。
   */
  const attachmentMissing = ref(false);

  /** 当 file/image 消息本地路径就绪、未失败、且为 image 时可预览。
   *  ⚠️ 刻意**不**为 `code` 子类型做内联预览：发送的文件就是文件（按文件卡片渲染），
   *  代码块只应来自「代码消息」（kind=code，输入框粘贴/发送的文本），而不是把 .js/.py
   *  这类文件内容拉出来渲染成代码块（用户反馈：复制 md 文件发送不应变成代码块）。 */
  const previewSubtype = computed<"image" | null>(() => {
    const meta = fileMeta.value;
    if ((msg.value.kind !== "file" && msg.value.kind !== "image") || !meta || !meta.path) return null;
    if (toValue(sendState) === "failed") return null;
    return meta.subtype === "image" ? "image" : null;
  });

  /**
   * 普通文件（subtype=file）没有"读预览"这条路径，因此拿不到可达性信号，
   * 需要单独问一次后端文件还在不在。图片附件由预览读取代劳，不重复探测。
   */
  const needsPresenceProbe = computed(() =>
    shouldProbePresence(msg.value.kind, fileMeta.value),
  );

  async function ensureAttachmentPreview() {
    const sub = previewSubtype.value;
    const meta = fileMeta.value;
    if (sub) {
      // 气泡宽只有 208px（见 MessageImageBubble 的 w-52）⇒ 用缩略图，别整份原图进气泡。
      // `loadThumbPreview` 在压不动时（GIF/小图/解码失败/无 canvas）**原样回退原图**，
      // 所以这条路径的行为与改造前一致，只是大图不再按原图那份体积长期占内存。
      // ⚠️ 点大图那条路（ImageLightbox）走的仍是 `loadFilePreview`（原图）—— 两份缓存
      // 分开正是为了不让"点开看清"变成"点开看糊"，详见 filePreview 里 thumbCache 的注释。
      const r = await loadThumbPreview(msg.value.msg_id, meta?.name ?? "");
      // await 期间该气泡可能已不满足预览条件（切换/失败）→ 丢弃，避免贴到错误气泡。
      if (previewSubtype.value !== sub) return;
      attachmentUrl.value = r.url ?? null;
      // 失败原因 → 词典键：文案不在 util 里写死，切语言时这里跟着变（zh / en 两档都由 t 决定）。
      previewNote.value = r.failure ? $t(PREVIEW_FAILURE_KEYS[r.failure]) : null;
      attachmentMissing.value = r.missing === true;
      return;
    }
    if (!needsPresenceProbe.value) {
      attachmentUrl.value = null;
      previewNote.value = null;
      attachmentMissing.value = false;
      return;
    }

    const msgId = msg.value.msg_id;
    const present = await api.mediaPresent(msgId);
    // 同上：期间消息可能已被替换（乐观 → 真实），只在仍指向同一条时落地。
    if (!needsPresenceProbe.value || msg.value.msg_id !== msgId) return;
    // 先算完再一次性落地：**不要**在 await 前清空 `previewNote` —— 那会让「已被清理」
    // 先消失、等 IPC 回来再出现（一帧的空白也算一次闪）。只有真的换了状态才改。
    attachmentUrl.value = null;
    attachmentMissing.value = !present;
    previewNote.value = present ? null : $t("msg.cleaned");
  }

  /**
   * 重算键：只有**真正影响结果**的原始值参与，且必须是**基本类型**（拼成一串）。
   *
   * ⚠️ 不要退回 `watch(() => [ ... ])`：getter 每次返回**新数组**，而 Vue 的变更判定
   * （`hasChanged`）对数组永远为真 —— 只要源里的某个 computed 失效，回调就会跑，
   * 哪怕它读出来的字段值一个都没变。`fileMeta`/`transfer` 正是这种 computed：
   * `chat.transfers` 换一次数组、`app.device` 换一次对象，它们就重算出**新对象**
   * （path/name/status 完全一致）。于是每轮无关刷新都会重跑一次探测，把文件上方的
   * 「已被清理」清空再补回 ⇒ 用户看到那行字一隐一现地闪（2026-11-09 实测）。
   *
   * 拼成字符串后 Vue 走 `Object.is`，值不变就**不会**触发。
   */
  const previewProbeKey = computed(() =>
    [
      previewSubtype.value ?? "",
      needsPresenceProbe.value ? "1" : "0",
      msg.value.msg_id,
      fileMeta.value?.path ?? "",
      fileMeta.value?.name ?? "",
      // 传输状态：收到 Done 时（字节刚落盘）必须重读预览，否则在途时读到的
      // "仍在接收"会把图片钉死在"加载失败/被清理"（真机 2026-09-14）。
      transfer.value?.status ?? "",
    ].join("\u0000"),
  );

  watch(previewProbeKey, () => void ensureAttachmentPreview(), { immediate: true });

  /** 消息流里的代码：只来自 inline code 消息（kind=code，输入框粘贴/发送的文本）。
   *  文件消息不再渲染成代码块——发送的文件就按文件卡片显示。 */
  const streamCode = computed<string | null>(() =>
    msg.value.kind === "code" ? msg.value.content : null,
  );
  const streamCodeClamped = computed(() =>
    streamCode.value ? codeNeedsClamp(streamCode.value) : false,
  );

  /**
   * 文件是否已就绪可打开：本地路径非空**且文件确实还在**
   * （发送方＝源文件；接收方＝传输完成落盘，路径经 file_transfers 持久化）。
   * 只看路径是不够的——「存储清理」删掉文件后消息里的 path 仍然存在，
   * 这时必须显示「已被清理」，而不是让用户点开才发现打不开。
   */
  const fileReady = computed(() => !!fileMeta.value?.path && !attachmentMissing.value);

  /**
   * 这条文件消息是否本机发出。
   *
   * Android 上「自己发的文件」点一下必须**没有任何响应**（用户明确要求）；
   * 长按气泡弹出的菜单不受影响，仍可另存/复制。
   */
  const isMineFile = computed(
    () => !!app.device?.device_id && msg.value.sender_id === app.device.device_id,
  );
  /**
   * 文件卡片是否可点开。
   *
   * - Android：自己发的文件 ⇒ 不可点（点击无响应）；收到的文件 ⇒ 可点（弹另存为）。
   * - 桌面端：保持原样（点开本地文件），不做这个限制。
   * 与 fileReady 分开：fileReady 还管"下载按钮/已被清理"的显示，不能被这里连累。
   */
  const fileTappable = computed(() => !(isAndroid && isMineFile.value));

  async function openFile() {
    // 点自己发的文件：静默返回（连 toast 都不给，避免"看起来有反应"）。
    if (!fileTappable.value) return;
    // 打开用**台账路径优先**：消息载荷里的 `path` 由对端写，后端会按 owner 回绑台账，
    // 这里先取同一份来源，合法文件才不会被自己的载荷字段挡在门外（SEC-01）。
    const path = transfer.value?.path || fileMeta.value?.path;
    const name = fileMeta.value?.name;
    if (!path || !name) {
      app.toast($t("msg.filePathUnavailable"), "error");
      return;
    }
    // 平台差异（Android 改走另存为）统一在 utils/localFile 里，与群文件面板同一条路径。
    try {
      await openLocalFile(path, name, msg.value.msg_id);
    } catch (e) {
      app.toastError(e, $t("msg.openFileFail"));
    }
  }

  async function saveAs() {
    const source = fileMeta.value?.path;
    const filename = fileMeta.value?.name;
    if (!source || !filename) {
      app.toast($t("msg.filePathUnavailable"), "error");
      return;
    }
    try {
      const r = await saveLocalFile(source, filename, msg.value.msg_id);
      if (r === "done") app.toast($t("msg.fileSaved"), "success");
    } catch (e) {
      app.toastError(e, $t("msg.saveFileFail"));
    }
  }

  /**
   * 右键「在文件夹中显示」（用户 2026-11-21：与微信一致 —— 文件在哪就在哪打开，不做文件库）。
   *
   * 路径来源与「另存为」**同一个**（`fileMeta.path`，已按 SEC-01 过滤：对端消息只认台账
   * 落盘位置，载荷里的 path 只有本机发出的才作数）⇒ 不存在"另存为能点、定位不能点"的岔口。
   *
   * 未落盘（传输中 / 已被清理）时不给入口 —— 入口由 `canRevealFile` 决定是否渲染，
   * 这里再判一次是防旁路（ActionSheet/快捷键）时拿着空路径调到插件。
   */
  async function revealFile() {
    const path = fileMeta.value?.path;
    if (!path) {
      app.toast($t("msg.filePathUnavailable"), "info");
      return;
    }
    try {
      await revealLocalFile(path);
    } catch (e) {
      app.toastError(e, $t("msg.openFileFail"));
    }
  }

  /**
   * 「在文件夹中显示」入口是否出现：**本地真有这份文件** + **这个平台有文件管理器**。
   *
   * 为什么要绑 path：文件还在传、或已被存储清理时，reveal 只会得到一句"文件不存在" ——
   * 与群文件面板同一条口径（没有 local_path 的行不弹菜单，而不是给灰项）。
   * 平台那一半与 `revealLocalFile` 的 `unsupported` 分支对应，两边读同一个事实。
   */
  const canRevealFile = computed(
    () => !isAndroid && !isIOS && !!fileMeta.value?.path,
  );

  return {
    transfer,
    fileMeta,
    fileReady,
    fileTappable,
    fileProgress,
    fileStatusText,
    fileStatusTone,
    attachmentUrl,
    attachmentMissing,
    previewNote,
    previewSubtype,
    streamCode,
    streamCodeClamped,
    openFile,
    saveAs,
    revealFile,
    canRevealFile,
  };
}
