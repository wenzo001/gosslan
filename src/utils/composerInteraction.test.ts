/**
 * 聊天输入框四项交互（2026-11-04）的守卫：
 *   ① 多行自增高 5 行封顶；
 *   ② 粘贴图片先入框、发送才发；
 *   ③ 输入框内表情渲染成图片 token；
 *   ④「回到最新」纯圆无文字且水平居中；
 *   ⑤ 单行输入框与多行主输入框的高度只允许三档（sm 36 / md 40 / lg 44）。
 *
 * 前两项是纯函数真值表；后四项读组件源码做**静态接线守卫**。
 * 为什么后三项要读源码：这些是"回退后界面看起来仍然正常"的退化 ——
 * 例：粘贴又改回即时发送、表情又变回文字短码，肉眼回归很难发现。
 * 每条注释都写明"删掉修复会红"的反例锚点，避免守卫空转。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import {
  COMPOSER_LINE_HEIGHT,
  COMPOSER_MAX_LINES,
  COMPOSER_VERTICAL_PADDING_PX,
  clampComposerHeight,
  composerMaxHeight,
} from "./composerLayout.ts";
import { pastedImageRejection } from "./composerAttachments.ts";
import { tsFnBody } from "./tsSource.ts";

const srcDir = join(import.meta.dirname, "..");
const composerSrc = readFileSync(join(srcDir, "components/chat/MessageComposer.vue"), "utf8");
const chatWindowSrc = readFileSync(join(srcDir, "components/ChatWindow.vue"), "utf8");
const backToLatestSrc = readFileSync(join(srcDir, "components/chat/BackToLatestButton.vue"), "utf8");

test("引用条出现后自动聚焦输入框，不移动已有光标", () => {
  assert.match(composerSrc, /watch\(\s*\(\) => props\.quote,\s*\(quote, previous\) => \{\s*if \(quote && quote !== previous\) void nextTick\(\(\) => focusEditor\(false\)\);/);
  const broken = composerSrc.replace("focusEditor(false)", "focusEditor(true)");
  assert.notEqual(broken, composerSrc, "反例 fixture 没替换成功");
  assert.equal(broken.includes("focusEditor(false)"), false);
});

test("输入框 5 行封顶后高度恒定（删掉 clamp 会红）", () => {
  assert.equal(COMPOSER_MAX_LINES, 5);
  const lineHeight = 14 * COMPOSER_LINE_HEIGHT;
  const max = composerMaxHeight(14);
  assert.equal(max, Math.round(lineHeight * COMPOSER_MAX_LINES + COMPOSER_VERTICAL_PADDING_PX));

  const contentHeights = Array.from(
    { length: 8 },
    (_, index) => Math.round((index + 1) * lineHeight + COMPOSER_VERTICAL_PADDING_PX),
  );
  const clamped = contentHeights.map((height) => clampComposerHeight(height, max));

  // 1→5 行逐步变高（平滑撑高），第 5 行恰好到封顶值。
  for (let lines = 2; lines <= COMPOSER_MAX_LINES; lines += 1) {
    assert.ok(clamped[lines - 1] > clamped[lines - 2], `${lines} 行应比 ${lines - 1} 行高`);
  }
  assert.equal(clamped[COMPOSER_MAX_LINES - 1], max);

  // 6→8 行恒定（内部滚动，不再变高）。
  for (let lines = COMPOSER_MAX_LINES + 1; lines <= 8; lines += 1) {
    assert.equal(clamped[lines - 1], max, `${lines} 行必须仍封顶`);
    assert.ok(contentHeights[lines - 1] > max, `${lines} 行内容确实超过了封顶值（反例前提）`);
  }
});

test("粘贴图片格式/体积校验给出具名原因（删掉校验会红）", () => {
  const maxBytes = 8 * 1024 * 1024;
  assert.equal(pastedImageRejection("image/png", 1024, maxBytes), null);
  assert.equal(pastedImageRejection("IMAGE/WEBP", 1024, maxBytes), null);
  assert.equal(pastedImageRejection("image/gif", maxBytes, maxBytes), null);
  assert.equal(pastedImageRejection("image/heic", 1024, maxBytes), "heic-needs-native-conversion");
  assert.equal(pastedImageRejection("IMAGE/HEIF", 1024, maxBytes), "heic-needs-native-conversion");
  // 反例前提：没有这道校验时下面两种都会返回 null，界面就会静默吞掉。
  assert.equal(pastedImageRejection("image/svg+xml", 1, maxBytes), "unsupported");
  assert.equal(pastedImageRejection("image/png", maxBytes + 1, maxBytes), "too-large");
});

test("粘贴图片只入框、按发送才 emit（回退成粘贴即发会红）", () => {
  const pasteBody = tsFnBody(composerSrc, "async function onPaste(");
  assert.ok(pasteBody.length > 0, "onPaste 必须存在（锚点缺失即失败，不空转）");
  assert.ok(pasteBody.includes("enqueuePastedImage"), "粘贴图片应加入待发送列表");
  // 反例锚点：如果哪天把图片改回"粘贴即 send-image"，这一条会直接红。
  assert.ok(!pasteBody.includes('emit("send-image"'), "粘贴阶段不能直接发送图片");

  const sendBody = tsFnBody(composerSrc, "function send(");
  assert.ok(sendBody.length > 0, "send 必须存在（锚点缺失即失败）");
  assert.ok(sendBody.includes('emit("send-image", file)'), "发送阶段才把待发送图片交出去");
  assert.ok(
    composerSrc.includes("const canSend = computed(() => hasDraft.value || pendingImages.value.length > 0);"),
    "纯图片也要能点发送键",
  );
  assert.ok(
    composerSrc.includes('v-if="pendingImages.length > 0"') &&
      composerSrc.includes("removePendingImage(image)"),
    "待发送图片必须有可删除的缩略预览",
  );
});

test("输入框表情渲染成图片 token（改回纯文字短码会红）", () => {
  const insertBody = tsFnBody(composerSrc, "function insertEmoji(");
  assert.ok(insertBody.includes("createEmojiToken(e)"), "插入表情必须走图片 token 构造");

  const tokenBody = tsFnBody(composerSrc, "function createEmojiToken(");
  assert.ok(tokenBody.includes("emoji-img"), "token 内必须渲染表情图片");
  assert.ok(tokenBody.includes("span.dataset.emoji = displayName"), "必须保留 [名字] 文本供发送");

  const serializeBody = tsFnBody(composerSrc, "function serializeDraft(");
  assert.ok(serializeBody.includes('classList.contains("emoji-token")'), "序列化必须识别表情 token");
  assert.ok(serializeBody.includes("el.dataset.emoji"), "序列化必须读回 [名字]");

  const syncBody = tsFnBody(composerSrc, "function syncDraftState(");
  assert.ok(syncBody.includes('querySelector(".emoji-token")'), "只有表情时也要判定为有草稿");
});

test("当前会话离底时只提示新消息，点击定位第一条未读", () => {
  assert.ok(chatWindowSrc.includes("exactAtBottom.value"), "自动贴底仍使用 150px nearBottom 容差");
  assert.ok(chatWindowSrc.includes("addNewMessageNotice(convId"), "离底 append 没有记录新消息");
  assert.ok(chatWindowSrc.includes("data-new-messages"), "没有用户可见的新消息标签");
  assert.ok(chatWindowSrc.includes("locateFirstNewMessage"), "标签没有接第一未读定位");
  assert.ok(chatWindowSrc.includes('@at-bottom="'), "精确回底没有清除提示");
});

test("回到最新按钮纯圆无文字且水平居中（回退成文字胶囊会红）", () => {
  // 2026-11-05 按钮从 ChatWindow 抽成组件（可见性改由几何现算）。
  // 判据搬到组件里，**同时**断言 ChatWindow 真的在用这个组件 —— 否则这条检查会退化成
  // "扫一个已经没人渲染的文件"，空转还永远是绿的。
  // 悬浮件统一走 `.surface-float`（不透明 float 档），
  // 锚点随类名一起搬；判据（纯圆 / 水平居中 / 无文字 / 热区不扩）一个字都没放宽。
  const marker = backToLatestSrc.indexOf('class="surface-float absolute bottom-4 left-1/2');
  assert.ok(marker >= 0, "按钮必须存在（锚点缺失即失败）");
  const open = backToLatestSrc.lastIndexOf("<button", marker);
  const close = backToLatestSrc.indexOf("</button>", marker);
  assert.ok(open >= 0 && close > marker, "必须能截到按钮块");
  const block = backToLatestSrc.slice(open, close + "</button>".length);

  for (const cls of ["left-1/2", "-translate-x-1/2", "rounded-full", "h-9", "w-9"]) {
    assert.ok(block.includes(cls), `按钮必须是水平居中的纯圆：缺 ${cls}`);
  }
  assert.ok(block.includes(":aria-label=\"visible ? t('chat.backToLatest') : undefined\""), "无障碍标签必须走 i18n");

  // 反例锚点 ①：热区只覆盖按钮本体。`tap-safe` 在 `@media (pointer: coarse)` 下用
  // `::after { inset: -8px 0 }` 把命中区扩到 44px —— 用户点图片时会先打到按钮。
  assert.ok(!block.includes("tap-safe"), "按钮本体不许挂 tap-safe（会扩热区）");
  assert.ok(!block.includes("::after"), "按钮不许用 ::after 扩热区");
  assert.ok(!block.includes("inset"), "按钮不许用 inset 扩热区");
  // 反例锚点 ②：不可见时必须 `pointer-events: none`（只隐藏不关命中区，等于还在抢热区）。
  assert.ok(block.includes("pointer-events-none"), "不可见档必须 pointer-events: none");
  assert.ok(block.includes("pointer-events-auto"), "可见档必须恢复 pointer-events");

  // ChatWindow 的接线（删掉就红）：可见性来自 VirtualList 的 `offBottom`，点击后才贴底。
  assert.ok(chatWindowSrc.includes("<BackToLatestButton"), "ChatWindow 必须渲染这个组件");
  assert.ok(
    chatWindowSrc.includes(':visible="showBackToLatest"'),
    "可见性必须绑 showBackToLatest（几何现算），不能回到 nearBottom",
  );
  assert.ok(chatWindowSrc.includes('@off-bottom="showBackToLatest = $event"'), "必须有 offBottom 接线");
  assert.ok(!chatWindowSrc.includes('v-if="!nearBottom"'), "旧的 nearBottom 门控必须删掉");

  // 无文字节点：剥掉注释与标签后只剩空白。若把 `{{ t('chat.backToLatest') }}`
  // 加回按钮正文，插值文本会留在 textOnly 里 ⇒ 这条会红。
  const textOnly = block.replace(/<!--[\s\S]*?-->/g, "").replace(/<[^>]*>/g, "");
  assert.equal(textOnly.trim(), "", "按钮内不允许出现文字节点");
});

test("输入卡四边内距与工具条同心圆角统一（卡片 p-3 / 编辑区横向 6 纵向扣半行距 / 无 -mx-1）", () => {
  const styleCss = readFileSync(join(srcDir, "style.css"), "utf8");
  const check = (composer: string, css: string) => {
    const issues: string[] = [];
    const card = composer.match(/<div[^>]*\bclass="([^"]*\bgosslan-composer\b[^"]*)"/)?.[1] ?? "";
    if (!card) issues.push("找不到输入卡 .gosslan-composer");
    if (!/\bp-3\b/.test(card)) issues.push("输入卡四边内距必须统一为 p-3（12px）");
    if (/\b(?:px-4|pb-3|pt-2)\b/.test(card)) issues.push("输入卡又出现 8/12/16 混合内距");
    const editor = composer.match(/class="([^"]*\bgosslan-composer-editor\b[^"]*)"/)?.[1] ?? "";
    if (!editor) issues.push("找不到编辑区 .gosslan-composer-editor");
    if (!/\bpx-1\.5\b/.test(editor) || !/\bpy-0\.5\b/.test(editor)) {
      issues.push("编辑区必须分开写 px-1.5（对齐 18px 光学列）与 py-0.5（补偿 leading-normal 的半行距）");
    }
    if (/\bp-1\.5\b/.test(editor) || /\bpx-0\.5\b/.test(editor)) {
      issues.push("编辑区又退回四边同值或 2px 横向内距（行高会多叠 3.5px）");
    }
    if (!composer.includes('class="mt-1.5 flex h-8 items-center gap-2"')) {
      issues.push("工具条必须 mt-1.5（行盒到工具条 8px），且不再用 -mx-1 负外边距");
    }
    if (/\bclass="-mx-1\b/.test(composer)) issues.push("工具条又出现了 -mx-1 负边距（破坏四边等距）");
    for (const needle of [
      "mx-1.5 mb-1.5 mt-1.5 flex items-center gap-1.5 rounded",
      "mx-1.5 mb-1.5 mt-1.5 flex items-center gap-2 rounded",
      "mx-1.5 mb-1 mt-1.5 flex gap-2 overflow-x-auto pb-0.5",
      "mx-1.5 mb-2 mt-1.5 flex items-center gap-2 text-meta",
    ]) {
      if (!composer.includes(needle)) {
        issues.push(`混合条带缺统一 18px 光学列/间距：找不到 ${needle}`);
      }
    }
    if (!css.includes("--gosslan-composer-control-radius: calc(var(--gosslan-radius-2xl) - 13px);")) {
      issues.push("工具条/发送键圆角必须保持与外框同心（22 − 13 = 9）");
    }
    if (COMPOSER_VERTICAL_PADDING_PX !== 4) {
      issues.push(`COMPOSER_VERTICAL_PADDING_PX=${COMPOSER_VERTICAL_PADDING_PX}，必须与编辑区 py-0.5 的 2+2=4 同步`);
    }
    return issues;
  };
  assert.deepEqual(check(composerSrc, styleCss), [], check(composerSrc, styleCss).join("\n"));

  // 反例自证 ①：把卡片改回 8/12/16 的不对称内距，必须报红。
  const oldCard = composerSrc.replace(
    "rounded-[var(--gosslan-radius-2xl)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-panel)] p-3",
    "rounded-[var(--gosslan-radius-2xl)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-panel)] px-4 pb-3 pt-2",
  );
  assert.notEqual(oldCard, composerSrc, "反例锚点没命中：输入卡 class 变了");
  assert.ok(check(oldCard, styleCss).length > 0, "不对称内距必须被抓住");
  // 反例自证 ②：把工具条圆角改成不同心，必须报红。
  const badRadius = styleCss.replace(
    "--gosslan-composer-control-radius: calc(var(--gosslan-radius-2xl) - 13px);",
    "--gosslan-composer-control-radius: calc(var(--gosslan-radius-2xl) - 8px);",
  );
  assert.notEqual(badRadius, styleCss, "反例锚点没命中：圆角 token 变了");
  assert.ok(check(composerSrc, badRadius).length > 0, "不同心的工具条圆角必须被抓住");
  // 反例自证 ③：编辑区改回 p-1.5（不扣半行距）必须报红。
  const oldEditor = composerSrc.replace("bg-transparent px-1.5 py-0.5 leading-normal", "bg-transparent p-1.5 leading-normal");
  assert.notEqual(oldEditor, composerSrc, "反例锚点没命中：编辑区 class 变了");
  assert.ok(check(oldEditor, styleCss).length > 0, "不扣行高半行距必须被抓住");
});

test("输入框高度收敛为三档（单行 36/40、多行 44；出现 h-7/h-8 会红）", () => {
  // 高度归外壳/工具条行所有的输入，逐条登记理由；不登记就会因"没有档位"判红。
  const heightOwnedByShell = new Set([
    "components/ConversationList.vue", // 输入在 SearchField 外壳内
    "components/search/ChatSearchDialog.vue", // 输入在 SearchField 外壳内
    "components/LogViewer.vue", // 输入在 SearchField 外壳内
    "components/ui/SearchField.vue", // 2026-12-17 统一搜索框：高度由 size 档（h-8/h-9/h-11）外壳决定
  ]);
  const walk = (dir: string): string[] =>
    readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) return walk(full);
      return entry.name.endsWith(".vue") ? [full] : [];
    });

  const offenders: string[] = [];
  let inspected = 0;
  for (const file of walk(srcDir)) {
    const rel = file.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (heightOwnedByShell.has(rel)) continue;
    // 剥掉注释，避免把注释里的 `h-7 = 28px` 或示例 `<input>` 当成真实控件。
    const src = readFileSync(file, "utf8")
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/\/\*[\s\S]*?\*\//g, "");
    for (const match of src.matchAll(/<(input|textarea)\b[\s\S]*?>/g)) {
      const tag = match[0];
      const type = (tag.match(/\btype="([^"]*)"/) ?? [])[1] ?? "text";
      // 非文本输入没有文字行高约束，不参与档位；`:type` 动态表达式按文本输入处理。
      if (["checkbox", "radio", "color", "file", "hidden", "range"].includes(type)) continue;
      // 多行 textarea 自增高/可拖拽，属于多行口径，不按单行三档约束。
      if (match[1] === "textarea") continue;
      const cls = (tag.match(/class="([^"]*)"/) ?? [])[1] ?? "";
      const heights = cls.match(/\b(?:min-)?h-\S+/g) ?? [];
      inspected += 1;
      const onTier = heights.length === 1 && (heights[0] === "h-9" || heights[0] === "h-10");
      if (!onTier) {
        const line = src.slice(0, match.index).split("\n").length;
        offenders.push(`${rel}:${line} 高度=${heights.join(",") || "(无)"}`);
      }
    }
  }

  // 反例自证：扫描空转（例如改了目录结构、注释误命中）会先在这里红，不会假绿。
  assert.ok(inspected >= 12, `至少要扫到 12 个单行文本输入，实际 ${inspected}`);
  assert.deepEqual(offenders, [], `只允许 h-9(36)/h-10(40)：\n${offenders.join("\n")}`);

  // 多行主输入框仍取 lg 档 44px；2026-11-09 起 44px 落在**行容器**上（编辑区按内容高走、
  // 单行在行里垂直居中）。判据跟着锚点一起搬家，反例自证也搬：摘掉行容器的 min-h-11 必须红。
  const hasTouch44 = (src: string) =>
    /class="flex min-h-11 items-center"/.test(src) && src.includes("gosslan-composer-editor");
  assert.ok(hasTouch44(composerSrc), "主输入框必须保留 lg 档 44px（min-h-11 落在行容器上）");
  assert.ok(!/gosslan-composer-editor min-h-10/.test(composerSrc), "不得回退到 40px 旧档");
  const noRow44 = composerSrc.replace('class="flex min-h-11 items-center"', 'class="flex items-center"');
  assert.notEqual(noRow44, composerSrc, "锚点没命中：输入行容器的类名绑定变了");
  assert.ok(!hasTouch44(noRow44), "把 44px 触控档从行容器摘掉必须判红");
});

/**
 * 2026-11-20 用户实报：「Shift+Enter 换行后只有光标下去了，整个显示区没滚，新行看不见」。
 * 浏览器对 `insertLineBreak` 不保证把 caret 滚进可视区 ⇒ 必须在换行后自己量、自己滚。
 * 这条是"只在输入框内容超过可视高度时才出现"的静默缺陷，静态判据盯接线、纯函数判增量。
 */
test("Shift+Enter 换行后把 caret 滚进可视区（删掉这句会红）", () => {
  const body = tsFnBody(composerSrc, "function onKeydown(");
  assert.ok(body.length > 200, "锚点缺失 ⇒ 这条判据没有分母");
  const at = body.indexOf('document.execCommand("insertLineBreak")');
  assert.ok(at >= 0, "换行仍必须走 insertLineBreak（统一 <br>；改回 insertParagraph 会造嵌套 div）");
  assert.match(
    body.slice(at),
    /requestAnimationFrame\(ensureCaretVisible\)/,
    "换行之后必须把 caret 滚进可视区（删掉 ⇒ 用户又只能盲打）",
  );
  // 正面：helper 必须真的量 caret 并交给纯函数判（不是只把 scrollTop 拉到底）
  assert.match(composerSrc, /function ensureCaretVisible\(\)/, "helper 不存在 ⇒ 接线断了");
  assert.match(
    composerSrc,
    /caretScrollDelta\(caret, el\.getBoundingClientRect\(\)\)/,
    "必须按 caret 矩形判，不能直接 scrollTop = scrollHeight（长文本中间换行会整块跳走）",
  );
  // 反例自证：删掉调用后，切片里不应再出现这个调用（证明上面不是命中注释）
  const broken = body.replace("requestAnimationFrame(ensureCaretVisible);", "");
  assert.doesNotMatch(
    broken.slice(broken.indexOf('document.execCommand("insertLineBreak")')),
    /requestAnimationFrame\(ensureCaretVisible\)/,
    "反例自证：删掉后仍匹配 ⇒ 判据在读注释",
  );
});

/**
 * 2026-12-17 用户实报：连续粘贴长文本时，编辑器已经封顶可滚，但内容停在上面、
 * 光标跑到下面看不见，要手动滚。粘贴两条路径都必须把 caret 滚进可视区。
 */
test("粘贴长文本后把 caret 滚进可视区（删掉会红）", () => {
  const helper = tsFnBody(composerSrc, "function scrollCaretVisibleAfterPaste(");
  assert.ok(helper.length > 20, "helper 不存在 ⇒ 接线断了");
  assert.match(helper, /flushComposerResize\(\)/, "先结清自适应高度再量 caret");
  assert.match(helper, /requestAnimationFrame\(ensureCaretVisible\)/, "下一帧把 caret 滚进可视区");

  const insertBody = tsFnBody(composerSrc, "function insertPastedText(");
  const atDispatch = insertBody.indexOf('el.dispatchEvent(new InputEvent("input"');
  const atScroll = insertBody.indexOf("scrollCaretVisibleAfterPaste()");
  assert.ok(atDispatch > 0 && atScroll > atDispatch, "一次插入主路径：补发 input 之后要滚到 caret");

  const pasteBody = tsFnBody(composerSrc, "async function onPaste(");
  const atFallback = pasteBody.indexOf('document.execCommand("insertText"');
  assert.ok(atFallback > 0, "兜底分支锚点缺失");
  assert.match(
    pasteBody.slice(atFallback),
    /scrollCaretVisibleAfterPaste\(\)/,
    "execCommand 兜底路径也要把 caret 滚进可视区",
  );
  // 反例自证：删掉主路径调用必须被抓到
  const broken = insertBody.replace("scrollCaretVisibleAfterPaste();", "");
  assert.notEqual(broken, insertBody, "锚点漂了");
  assert.ok(broken.indexOf("scrollCaretVisibleAfterPaste()") < 0, "删掉调用后判据还绿 ⇒ 在空转");
});

/**
 * @ 候选列表的键盘滚动跟随（2026-11-27 用户实测：↑↓ 选到下面，列表还停在顶部）。
 *
 * 三条一起才成立：① 拿到 OverlayScroll 暴露的**真正滚动层**（宿主 overflow:hidden）；
 * ② 用 rect 差值做「居中」，不碰外层聊天流；③ ↑↓ 两个分支都在 nextTick 后调用。
 * 删掉任意一条，用户能选到看不见的候选人。
 */
test("PEF-11：连续 N 次视觉测高只排一帧，强制 flush 立即结清且可取消", () => {
  const body = tsFnBody(composerSrc, "function createComposerResizeBatcher(");
  assert.ok(body.includes("requestAnimationFrame"), "测高批处理器锚点缺失");
  const factory = new Function(
    "requestAnimationFrame",
    "cancelAnimationFrame",
    `${body.replace("flush: () => void", "flush").replace("frame: number | null", "frame")}; return createComposerResizeBatcher;`,
  );
  let cancelled = 0;
  const frames = new Map<number, () => void>();
  let id = 0;
  const makeBatcher = factory(
    (callback: () => void) => { const frame = ++id; frames.set(frame, callback); return frame; },
    (frame: number) => { cancelled += 1; frames.delete(frame); },
  );
  let measured = 0;
  const batcher = makeBatcher(() => { measured += 1; });
  for (let i = 0; i < 20; i += 1) batcher.schedule();
  assert.equal(frames.size, 1, "N 次 input 排了 N 帧 ⇒ 没有合批");
  assert.equal(measured, 0);
  const firstFrame = frames.keys().next().value!;
  frames.get(firstFrame)!();
  frames.delete(firstFrame);
  assert.equal(measured, 1);
  batcher.schedule();
  batcher.flush();
  assert.equal(measured, 2, "发送/恢复可见不能等 rAF");
  assert.equal(cancelled, 1, "强制 flush 必须取消旧帧，避免同一帧再测一次");
  batcher.schedule();
  batcher.cancel();
  assert.equal(frames.size, 0);
  assert.equal(measured, 2);
});

test("PEF-11：草稿仍逐 input 同步保存，视觉测高才进 rAF", () => {
  const body = tsFnBody(composerSrc, "function onInput(");
  assert.ok(body.length > 100);
  assert.equal((body.match(/persistDraft\(\);/g) ?? []).length, 1, "每个 input 都必须同步保存草稿");
  assert.equal((body.match(/scheduleComposerResize\(\);/g) ?? []).length, 1);
  assert.doesNotMatch(body, /requestAnimationFrame\(persistDraft\)/, "草稿保存被错误延到帧后");
  const broken = body.replace("persistDraft();", "");
  assert.doesNotMatch(broken, /persistDraft\(\);/, "反例：删掉逐事件保存后仍命中");
});

test("PEF-11：IME 不发送；发送前同步 flush，切会话/恢复/卸载也结清", () => {
  const keydown = tsFnBody(composerSrc, "function onKeydown(");
  assert.ok(keydown.indexOf("if (imeKey(e)) return;") < keydown.indexOf("send();"), "IME 放行必须早于发送判定");
  const send = tsFnBody(composerSrc, "function send(");
  assert.ok(send.indexOf("flushComposerResize();") >= 0);
  assert.ok(send.indexOf("flushComposerResize();") < send.indexOf('emit("send"'), "发送高度不能等 rAF");
  assert.match(composerSrc, /restoreDraft\(props\.convId\);\s*draftOwnership = completeComposerDraftTransition[\s\S]*?flushComposerResize\(true\);/);
  assert.match(tsFnBody(composerSrc, "function restorePasteUndo("), /flushComposerResize\(\);/);
  assert.ok(composerSrc.includes("onUnmounted(() => {\n  flushComposerResize();\n  composerResizeBatcher.cancel();"), "卸载必须结清并取消待测帧");
});

test("@ 候选列表：↑↓ 选中项必须居中跟随滚动", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components/chat/MessageComposer.vue"),
    "utf8",
  );
  assert.match(src, /ref="mentionScrollRef"/, "OverlayScroll 上没有 ref，拿不到滚动层");
  assert.match(src, /data-mention-index/, "候选项没有定位锚点");
  assert.match(src, /function scrollMentionActiveIntoView\(\)/, "滚动帮助函数不存在");
  assert.match(src, /scrollElement\(\)/, "必须用 OverlayScroll.expose 的 scrollElement()");
  assert.match(
    src,
    /er\.top \+ er\.height \/ 2 - \(vr\.top \+ vr\.height \/ 2\)/,
    "居中口径：项中心对齐视口中心",
  );
  assert.equal(
    (src.match(/void nextTick\(scrollMentionActiveIntoView\);/g) ?? []).length,
    2,
    "↑ 与 ↓ 两个分支都必须在 nextTick 后滚动（少一个就有一半方向不跟随）",
  );
  // 反例自证：把两处调用都删掉后，判据不再成立（证明不是命中注释）。
  const broken = src.split("void nextTick(scrollMentionActiveIntoView);").join("");
  assert.equal((broken.match(/void nextTick\(scrollMentionActiveIntoView\);/g) ?? []).length, 0);
});

test("@ 成员列表的键盘选中行必须走统一选中语义（不许裸 list-active 导致暗色隐形）", () => {
  // 2026-12-11 用户截图：暗色模式 @ 列表的选中行"看不清"。
  // 根因不是透明度，是**两个 token 同值**：`--gosslan-list-active`（暗 #2e2f31）与
  // `.surface-float` 的 `--gosslan-surface-float`（暗 #2e2f31）恰好相等 ⇒ 选中行 1.00:1。
  // 口径改为「主色实底 + on-primary 前景」：tokenContrast 契约已保证这一对 ≥4.5:1，
  // 且实底 vs 面板 ≥3:1（控件边界可见）；与 macOS「列表选中 = accent 高亮」一致
  // （focus-and-selection.md › Best practices）。
  const at = composerSrc.indexOf("i === mentionActive");
  assert.ok(at >= 0, "找不到 @ 列表选中分支 ⇒ 判据要跟着搬");
  const branch = composerSrc.slice(at, at + 240);
  assert.ok(
    branch.includes("gosslan-row-selected"),
    "选中行必须走全站唯一的选中语义类（中性底 + accent 引导条）",
  );
  assert.ok(
    !branch.includes("bg-[var(--gosslan-list-active)]"),
    "不许退回裸 list-active 背景：暗色下与浮层底同色（用户报的不可见）",
  );
  // 反例自证：把语义类换回裸 list-active 背景，本判据必须能抓到。
  const brokenBranch = branch.replace("gosslan-row-selected", "bg-[var(--gosslan-list-active)]");
  assert.notEqual(brokenBranch, branch, "反例 fixture 没替换成功");
  assert.ok(!brokenBranch.includes("gosslan-row-selected"));
});

