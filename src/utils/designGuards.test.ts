import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { disabledOpacityFromClasses, disabledOpacityFromRule, parseTokenScopes } from "./tokenContrast.ts";
import { TODO_AUTO_ARCHIVE_DAYS } from "./todos.ts";
import { mentionHighlightBg } from "./chatStyle.ts";
import { tsFnBody } from "./tsSource.ts";
import { readChatStoreSrc } from "../../scripts/chatStoreSrc.ts";
import {
  checkBubbleMetricsCoupling,
  findTemplateSlotIssues,
  checkStyleCascade,
  checkUnreadBadgeComponent,
  findHandWrittenBadges,
  findMenuWithoutSurface,
  findAvatarFaceWithoutAriaHidden,
  findModifierClassWithoutStyle,
  modifierClassesUsed,
  findRetiredLetterAvatarUsage,
  findHoverRevealIssues,
  findOutlineNoneWithoutFocusRing,
  findSmallTapTargets,
  findTappableWithoutKeyboard,
  countClickActionTags,
  findTruncationWithoutTitle,
  findPreWrapWithoutBreak,
  countPreWrapSites,
  checkTextFieldFocusRing,
  checkOpaqueSurfaces,
  checkSkeletonStatic,
  checkComposerSurface,
  checkConcentricGeometry,
  checkOpaqueChromeSurfaces,
  checkSelectionContract,
  findNestedThemeRuleIssues,
  findHandRolledSegmentLoops,
  findTopInsetWithoutBottomInset,
  findFixedOverlayWithoutWindowSafeTop,
  findMessageImageWithoutFetchHint,
  findFreshEmptyArrayProp,
  countListPropBindings,
  checkImageBubbleHeightSources,
  checkMergeCardHeightCoupling,
  countClassAttrs,
  findRawPlatformCheckInViewLayer,
  countCommonLayerPlatformImports,
  findImgTags,
  checkTodoCardImageLimit,
  checkTodoDraftForm,
  findLiteralRadiusClasses,
  findDirectLucideImports,
  findUnknownIconNames,
  findIconSizeDrift,
  findHandWrittenSolidDangerButtons,
  findHandWrittenCancelButtons,
  findDangerFooterLayoutIssues,
  findHandWrittenOutlineButtons,
  sharedButtonChromeIssues,
  findPrimaryFillWithoutOnPrimary,
  findNativeSelect,
  findVHtmlSinks,
  V_HTML_ALLOWED,
  checkContainImageClip,
  checkBackToLatestStable,
  findRawCardPadding,
  checkBootSkeletonGeometry,
  checkBootSkeletonTokens,
  BOOT_TOKEN_RULES,
  BOOT_TOKENS_MARKER,
  buildBootTokens,
  checkBootCapBrandSafe,
  checkAcceptFirstMouse,
  findTransparentFieldBorder,
  findRawPlaceholderColor,
  findMissingPlaceholderRule,
  safeInsetPx,
  findEdgeIntrusions,
  findRawSafeAreaEnvIssues,
  checkTitlebarMirror,
  captionAvatarRect,
  checkComposerUnitDelete,
  EDGE_STATUS_BAR_PX,
  EDGE_CORNER_RADIUS_PX,
} from "./designGuards.ts";

// ---------------- ⓪ 选中态/原生控件颜色必须吃主题变量（#35-N7） ----------------
// 判的是形状而不是像素：写死十六进制在换主题色时不会跟着走，等于把"跟随主题"又做回硬编码。
test("⓪ ::selection 与 accent-color 必须吃主题变量（#35-N7）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const sel =
    /::selection\s*{[^}]*background:\s*color-mix\(\s*in srgb,\s*var\(--gosslan-primary\)/.exec(css);
  assert.ok(sel, "style.css 里必须有 ::selection，且背景由 --gosslan-primary 现算（不许写死十六进制）");
  assert.match(
    css,
    /accent-color:\s*var\(--gosslan-primary\)/,
    "input/select/textarea/progress 的 accent-color 必须吃主题变量",
  );
});

// ---------------- ㉚ 主题色规则必须在顶层（#35-N7 的真实缺陷） ----------------
// 判"有没有写"挡不住这次这种"写了但匹配不到"：两条规则被写在 input{…} 的括号里，
// 原生嵌套把它们编译成后代选择器（`input ::selection` / `[contenteditable=""] progress`），
// 源码正则照过、产物里整条不生效。所以这里判的是**嵌套深度**，并且反向用例就是当时的真实写法。
test("㉚ 真实 style.css：两条主题色规则都在顶层（0 条报红）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(findNestedThemeRuleIssues(css), []);
});

test("㉚ 反向用例：写在 input{} 括号里 → 两条都报红（这就是 2026-10-09 之前的实际形状）", () => {
  const nested = `input,textarea,select,[contenteditable="true"] {
  caret-color: var(--gosslan-primary);
  ::selection {
    background: color-mix(in srgb, var(--gosslan-primary) 30%, transparent);
    color: inherit;
  }
  input, select, textarea, progress {
    accent-color: var(--gosslan-primary);
  }
}
`;
  const msgs = findNestedThemeRuleIssues(nested).map((i) => i.message);
  assert.equal(msgs.length, 2, msgs.join("\n"));
  assert.ok(msgs.some((m) => m.includes("::selection")), msgs.join("\n"));
  assert.ok(msgs.some((m) => m.includes("accent-color")), msgs.join("\n"));
});

test("㉚ 两条都缺 → 也报红（判据不许因为「没写」而静默绿）", () => {
  const msgs = findNestedThemeRuleIssues("a { color: red }").map((i) => i.message);
  assert.equal(msgs.length, 2, msgs.join("\n"));
});

test("㉚ 媒体查询里写 ::selection 是合法形状，不许误伤", () => {
  const ok = `@media (prefers-reduced-transparency: reduce) {
  ::selection { background: color-mix(in srgb, var(--gosslan-primary) 30%, transparent); }
}
progress { accent-color: var(--gosslan-primary) }
`;
  assert.deepEqual(findNestedThemeRuleIssues(ok), []);
});

// ---------------- ① 悬停揭示必须有触屏兜底 ----------------
//
// 真实事故（2026-09-10 审计 P0-1）：会话行的删除键写成
// `hidden` + `group-hover/conv:flex` —— 桌面能删、**Android 上按钮永远不显示**，
// 因为触屏没有 hover。第一段用例就是照当时的真实写法缩写的。

test("复现历史缺陷：hidden + group-hover:flex 没有兜底类 → 报出", () => {
  const buggy = `<template>
  <div class="group/conv relative flex h-[64px]">
    <button class="absolute bottom-1.5 right-1.5 z-10 hidden h-6 w-6 group-hover/conv:flex">
      <X />
    </button>
  </div>
</template>`;
  const issues = findHoverRevealIssues(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 3, "应精确指到那一行");
  assert.match(issues[0].message, /永远不显示/);
});

test("加了 hover-reveal 之后通过", () => {
  const fixed = `<template>
  <button class="hover-reveal hidden h-6 w-6 group-hover/conv:flex"><X /></button>
</template>`;
  assert.deepEqual(findHoverRevealIssues(fixed), []);
});

test("opacity-0 + group-hover 揭示 → 需要 hover-reveal-op", () => {
  const buggy = `<template>
  <span class="absolute inset-0 bg-black/40 opacity-0 transition group-hover:opacity-100"><Camera /></span>
</template>`;
  const issues = findHoverRevealIssues(buggy);
  assert.equal(issues.length, 1);
  assert.match(issues[0].message, /hover-reveal-op/);

  const fixed = buggy.replace('class="absolute', 'class="hover-reveal-op absolute');
  assert.deepEqual(findHoverRevealIssues(fixed), []);
});

test("常显但 hover 时更不透明（opacity-70 → opacity-100）不算揭示，不报", () => {
  const ok = `<template>
  <button class="opacity-70 transition hover:opacity-100"><Copy /></button>
</template>`;
  assert.deepEqual(findHoverRevealIssues(ok), []);
});

test("独立的 hover 效果（不是揭示）不报", () => {
  const ok = `<template>
  <button class="hidden hover:bg-red-500/10"><X /></button>
  <button class="opacity-0 hover:opacity-100"><X /></button>
</template>`;
  assert.deepEqual(findHoverRevealIssues(ok), []);
});

test("逃生阀：带 hover-reveal-ok 的文件整体跳过", () => {
  const optedOut = `<!-- hover-reveal-ok -->
<template><button class="hidden group-hover:flex"><X /></button></template>`;
  assert.deepEqual(findHoverRevealIssues(optedOut), []);
});

// ---------------- ② 辅助功能降级块与触屏兜底 ----------------

const OK_CSS = `
.kb-reveal { opacity: 0; pointer-events: none; }
.kb-reveal:focus-visible,
.kb-reveal-on { opacity: 1; pointer-events: auto; }

@media (hover: none) {
  .hover-reveal { display: flex !important; }
  .hover-reveal-op { opacity: 1 !important; }
  .kb-reveal { opacity: 1; pointer-events: auto; }
}

@media (prefers-contrast: more) {
  :root { --gosslan-border: #94a3b8; }
}
`;

test("高对比度与触屏兜底齐全 → 通过", () => {
  assert.deepEqual(checkStyleCascade(OK_CSS), []);
});

test("缺少高对比度 / hover 兜底块 → 都要报", () => {
  const bare = `.kb-reveal { opacity: 0; }\n`;
  const messages = checkStyleCascade(bare).map((i) => i.message).join("\n");
  assert.match(messages, /提高对比度/);
  assert.match(messages, /hover: none/);
});

test(".hover-reveal 定义在 (hover: none) 之外 → 报出（会在有 hover 的设备上也常显）", () => {
  const wrong = `
.hover-reveal { display: flex !important; }
.hover-reveal-op { opacity: 1 !important; }
@media (hover: none) {
  .tap-safe { position: relative; }
}
@media (prefers-contrast: more) { :root { --gosslan-border: #94a3b8; } }
`;
  const messages = checkStyleCascade(wrong).map((i) => i.message).join("\n");
  assert.match(messages, /@media \(hover: none\) 之外/);
});

// ---------------- ③ 未读徽标必须走唯一实现 ----------------
//
// 真实踩坑（2026-09-12，用户反馈「红点数字没在圆里居中，上宽下窄」）：
// 徽标数字需要 1.5px 光学补偿才能垂直居中（字形在行盒里天然偏下：实测上间隙 10 /
// 下间隙 7，2x 截图，三处徽标一致）。而 5 处手写副本里有 2 处漏了配套的
// `leading-none` —— 同一徽标在不同位置基线不一致。第一段用例照当时的真实写法缩写。

test("复现历史缺陷：手写未读徽标 → 报出并指向替代组件", () => {
  const buggy = `<template>
  <span class="relative">
    <MessageCircle class="h-5 w-5" />
    <span
      v-if="chat.totalUnread > 0"
      class="absolute -right-2.5 -top-1 flex h-4 min-w-4 items-center justify-center rounded-full bg-[var(--gosslan-danger)] px-1 text-[11px] font-medium text-white"
    >
      {{ chat.totalUnread }}
    </span>
  </span>
</template>`;
  const issues = findHandWrittenBadges(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 6, "应精确指到那一行（class 所在行）");
  assert.match(issues[0].message, /UnreadBadge/);
});

test("改用 UnreadBadge 组件之后通过", () => {
  const fixed = `<template>
  <span class="relative">
    <MessageCircle class="h-5 w-5" />
    <UnreadBadge v-if="chat.totalUnread > 0" :count="chat.totalUnread" class="absolute -right-2.5 -top-1" />
  </span>
</template>`;
  assert.deepEqual(findHandWrittenBadges(fixed), []);
});

test("单独用 min-w-4 或单独用 danger 色、但不是徽标的元素，不报", () => {
  const ok = `<template>
  <span class="min-w-4 rounded px-2">标签</span>
  <span class="bg-[var(--gosslan-danger)] px-2 text-white">错误提示</span>
</template>`;
  assert.deepEqual(findHandWrittenBadges(ok), []);
});

test("徽标组件自身缺补偿或缺 leading-none → 都要报", () => {
  const full =
    '<span class="flex h-4 min-w-4 items-center justify-center rounded-full ' +
    'bg-[var(--gosslan-danger)] px-1 pb-[1.5px] text-[11px] leading-none text-white">3</span>';
  assert.deepEqual(checkUnreadBadgeComponent(full), []);

  const noPad = full.replace(" pb-[1.5px]", "");
  assert.equal(checkUnreadBadgeComponent(noPad).length, 1);
  assert.match(checkUnreadBadgeComponent(noPad)[0].message, /pb-\[1\.5px\]/);

  const noLeading = full.replace(" leading-none", "");
  assert.equal(checkUnreadBadgeComponent(noLeading).length, 1);
  assert.match(checkUnreadBadgeComponent(noLeading)[0].message, /leading-none/);
});

test("注释里提到类名、真实 class 属性里没有 → 仍要报（防「因为注释而通过」）", () => {
  // 首版护栏用 `src.includes("pb-[1.5px]")` 扫全文，于是组件 JSDoc 里提到这些类名
  // 就"通过"了 —— 是空转护栏。这条用例把这个假通过固化成反面样本。
  const commentOnly = `<!-- 参考写法：pb-[1.5px] leading-none -->
<span class="flex h-4 min-w-4 items-center justify-center rounded-full bg-[var(--gosslan-danger)] px-1 text-[11px] text-white">3</span>`;
  const issues = checkUnreadBadgeComponent(commentOnly);
  assert.equal(issues.length, 2, "补偿与 leading-none 都缺，两条都要报");
  assert.match(issues.map((i) => i.message).join("\n"), /pb-\[1\.5px\]/);
});

// ---------------- ④ 截断文本必须有 title / aria-label ----------------
//
// 真实背景：`truncate` 把名字/地址/文件名截成「…」，完整内容只留在 DOM 里 ——
// 只有在界面上真去 hover 才会发现「看不到全名」。用户 2026-09-10 审计与
// 2026-09-12 反馈各报了一次（消息列表名、通讯录名、引用预览条…）。
// 首段用例照当时的真实写法（截断但无 title）缩写。

test("复现历史缺陷：truncate 但没有 title → 报出并指到那一行", () => {
  const buggy = `<template>
  <span class="truncate text-sm">{{ name }}</span>
</template>`;
  const issues = findTruncationWithoutTitle(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 2, "应精确指到那一行");
  assert.match(issues[0].message, /title/);
});

test("跨行的开标签（class 与内容分行）也要抓到", () => {
  const multiline = `<template>
  <span
    class="truncate text-sm"
  >{{ name }}</span>
</template>`;
  assert.equal(findTruncationWithoutTitle(multiline).length, 1);
});

test("补了 :title 或 aria-label 之后通过", () => {
  const fixed = `<template>
  <span class="truncate text-sm" :title="name">{{ name }}</span>
  <span class="truncate text-sm" aria-label="x">x</span>
</template>`;
  assert.deepEqual(findTruncationWithoutTitle(fixed), []);
});

test("注释里提到 truncate、真实 class 里没有 → 不误报", () => {
  const commentOnly = `<!-- 这里不要写 truncate -->
<template><span class="text-sm">{{ name }}</span></template>`;
  assert.deepEqual(findTruncationWithoutTitle(commentOnly), []);
});

test("注释里提到 title、真实元素没有 → 仍要报（防「因为注释而通过」）", () => {
  const commentOnly = `<!-- 参考写法：truncate + :title -->
<template>
  <span class="truncate text-sm">{{ name }}</span>
</template>`;
  assert.equal(findTruncationWithoutTitle(commentOnly).length, 1);
});

test("逃生阀：带 truncate-title-ok 注释的文件整体跳过", () => {
  const optedOut = `<!-- truncate-title-ok：恒为短文案 -->
<template><span class="truncate">在线</span></template>`;
  assert.deepEqual(findTruncationWithoutTitle(optedOut), []);
});

// ---------------- ⑤ 气泡排版必须与虚拟列表高度度量一致 ----------------
//
// 真实背景：`previewMetrics.ts` 的 `TEXT_LINE_RATIO` / `TEXT_BUBBLE_PADDING`
// 是气泡组件 `leading-*` / `py-*` 的镜像。2026-09-12 收紧到 `py-1.5 + leading-normal`；
// 2026-11-07 画板回到 36px 内容盒，改成 `py-2 + leading-[1.4286]`（两处必须同时改）
// —— 只改一处不会报错、不会让任何行为测试变红，只有滚动到相邻消息才会互相遮挡。

test("任意值行高 leading-[1.4286] 也要核对（不能只认具名档）", () => {
  const bubble = `<template>
  <div class="group relative min-w-0 px-3 py-2 leading-[1.4286]"></div>
</template>`;
  const ok = `const TEXT_LINE_RATIO = 1.4286;\nconst TEXT_BUBBLE_PADDING = 16;`;
  assert.deepEqual(checkBubbleMetricsCoupling(bubble, ok), []);
  // 反例：度量退回旧口径 1.5 必须红，并指出组件实际行高 1.4286。
  const bad = checkBubbleMetricsCoupling(
    bubble,
    `const TEXT_LINE_RATIO = 1.5;\nconst TEXT_BUBBLE_PADDING = 16;`,
  );
  assert.equal(bad.length, 1);
  assert.match(bad[0].message, /1\.4286/);
});

test("复现风险：气泡行高与度量不一致 → 报出并给出应改的数值", () => {
  const bubble = `<template>
  <div class="group relative min-w-0 px-3 py-1.5 leading-relaxed" :style="bubbleStyle"></div>
</template>`;
  const metrics = `const TEXT_LINE_RATIO = 1.5;\nconst TEXT_BUBBLE_PADDING = 12;`;
  const issues = checkBubbleMetricsCoupling(bubble, metrics);
  assert.equal(issues.length, 1);
  assert.match(issues[0].message, /leading-relaxed/);
  assert.match(issues[0].message, /1\.625/, "应指出组件实际行高");
});

test("复现风险：气泡内边距与度量不一致 → 报出", () => {
  const bubble = `<template>
  <div class="group relative min-w-0 px-3 py-2 leading-normal"></div>
</template>`;
  const metrics = `const TEXT_LINE_RATIO = 1.5;\nconst TEXT_BUBBLE_PADDING = 12;`;
  const issues = checkBubbleMetricsCoupling(bubble, metrics);
  assert.equal(issues.length, 1);
  assert.match(issues[0].message, /16px/);
});

test("两边一致 → 通过", () => {
  const bubble = `<template>
  <div class="group relative min-w-0 px-3 py-1.5 leading-normal"></div>
</template>`;
  const metrics = `const TEXT_LINE_RATIO = 1.5;\nconst TEXT_BUBBLE_PADDING = 12;`;
  assert.deepEqual(checkBubbleMetricsCoupling(bubble, metrics), []);
});

test("找不到气泡根元素 / 缺少常量 → 显式报出（不静默通过）", () => {
  assert.equal(checkBubbleMetricsCoupling(`<template><div></div></template>`, "x").length, 1);
  const bubble = `<template><div class="min-w-0 leading-normal py-1.5"></div></template>`;
  assert.equal(checkBubbleMetricsCoupling(bubble, "const NOTHING = 1;").length, 2);
});

// ---------------- ⑥ 可点击元素必须能用键盘触发 ----------------
//
// 真实情况（2026-09-12 复核）：好友选择行、图片/文件气泡、指纹复制都是 `div @click`。
// 触屏和鼠标都能用，**键盘完全够不着** —— 这类缺陷在真机上"能用"，只有拿键盘走一遍
// 或开读屏才会发现，因此必须由机器盯住。

test("复现真实缺陷：div + @click 没有任何键盘/语义补充 → 报出", () => {
  const buggy = `<template>
  <div class="cursor-pointer" @click="open()">打开</div>
</template>`;
  const issues = findTappableWithoutKeyboard(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 2, "应精确指到那一行");
  assert.match(issues[0].message, /Tab 不到/);
});

test("role + tabindex + 回车/空格键处理之后通过", () => {
  const fixed = `<template>
  <div role="button" tabindex="0" @click="open()" @keydown.enter.prevent="open()" @keydown.space.prevent="open()">打开</div>
</template>`;
  assert.deepEqual(findTappableWithoutKeyboard(fixed), []);
});

test("补上焦点或键盘事件即可放行（含 :tabindex 绑定形式）", () => {
  for (const extra of [
    ':role="ready ? \'button\' : undefined"', // 动态 role 推断不出值 ⇒ 不报（报了就是假红）
    'tabindex="0"',
    ':tabindex="ready ? 0 : undefined"',
    '@keydown.enter="open()"',
    'v-on:keyup.enter="open()"',
    'role="dialog" tabindex="-1"', // 容器角色：本就不该进 Tab 序
    'role="textbox" contenteditable="true"', // contenteditable 自己就可聚焦
  ]) {
    const ok = `<template>\n  <div @click="open()" ${extra}>x</div>\n</template>`;
    assert.deepEqual(findTappableWithoutKeyboard(ok), [], `补 ${extra} 后不该再报`);
  }
});

test("⑥ 的洞（2026-10-10 补，roadmap N19）：静态 button 类 role 但没有 tabindex ⇒ 仍然要报", () => {
  // 这条原来用 OR 判定，于是 role="button" 单独存在就放行 —— 而 role 只给"读屏念得出按钮"，
  // **不给可聚焦性**，键盘照样 Tab 不到。真实形状就是置顶行那颗 `span role="button"`。
  const hole = `<template>\n  <span role="button" @click.stop="togglePin(p.id)">✕</span>\n</template>`;
  const issues = findTappableWithoutKeyboard(hole);
  assert.equal(issues.length, 1, `该报一条，现数 ${issues.length}`);
  assert.match(issues[0].message, /没有 `tabindex`/);
  assert.equal(issues[0].line, 2);
  // 同一条改成真按钮就不再报（这就是建议的修法）
  assert.deepEqual(
    findTappableWithoutKeyboard('<template>\n  <button type="button" @click.stop="f()">✕</button>\n</template>'),
    [],
  );
  // 动态 role 不报（推断不出值）；容器角色不报
  assert.deepEqual(
    findTappableWithoutKeyboard('<template>\n  <span :role="k" @click="f()">x</span>\n</template>'),
    [],
  );
});

test("遮罩层（aria-hidden）不是按钮，不报", () => {
  const backdrop = `<template>
  <div class="fixed inset-0 bg-black/40" aria-hidden="true" @click="emit('close')" />
</template>`;
  assert.deepEqual(findTappableWithoutKeyboard(backdrop), []);
});

test("只拦冒泡的 @click.stop 不是动作，不报", () => {
  const stopper = `<template>
  <div class="surface-float absolute" @click.stop>
    <span>内容</span>
  </div>
</template>`;
  assert.deepEqual(findTappableWithoutKeyboard(stopper), []);
});

test("原生按钮与链接不在扫描范围", () => {
  const native = `<template>
  <button type="button" @click="open()">打开</button>
  <a href="#" @click.prevent="open()">链接</a>
  <label @click="pick()">选择</label>
</template>`;
  assert.deepEqual(findTappableWithoutKeyboard(native), []);
});

test("tap-keyboard-ok 逃生阀：整文件跳过", () => {
  const withEscape = `<!-- tap-keyboard-ok -->
<template>
  <div @click="open()">x</div>
</template>`;
  assert.deepEqual(findTappableWithoutKeyboard(withEscape), []);
});

// ---------------- ⑦ `outline-none` 必须自带焦点指示 ----------------
//
// 真实缺陷（2026-09-12）：全局焦点环写在 `:where(...)` 里（特异性 0），
// 会被 Tailwind 的 `.outline-none`（0,1,0）**静默覆盖** —— 7 处输入框
// （含最高频的消息输入框）因此完全没有焦点指示，而代码看起来"有全局规则在管"。
// 这条护栏把"关掉了轮廓就必须自己给指示"钉死。

test("复现真实缺陷：outline-none 且没有替代指示 → 报出", () => {
  const buggy = `<template>
  <input class="w-full outline-none" />
</template>`;
  const issues = findOutlineNoneWithoutFocusRing(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 2);
  assert.match(issues[0].message, /静默覆盖/);
});

test("给了替代焦点指示就通过（ring / border 都算）", () => {
  for (const extra of [
    "focus:ring-2 focus:ring-primary",
    "focus-visible:ring-2 focus-visible:ring-primary",
    "focus:border-[var(--gosslan-primary)]",
    "focus-visible:outline-none focus-visible:ring-1",
  ]) {
    const ok = `<template>\n  <input class="outline-none ${extra}" />\n</template>`;
    assert.deepEqual(findOutlineNoneWithoutFocusRing(ok), [], `带 ${extra} 时不该报`);
  }
  // 2026-12-17 统一输入框：`.gosslan-field` 的焦点由 style.css 的 :focus-within 边框提供。
  const field = `<template>\n  <input class="gosslan-field outline-none" />\n</template>`;
  assert.deepEqual(findOutlineNoneWithoutFocusRing(field), [], "gosslan-field 必须被认作边线级焦点指示");
  const bare = `<template>\n  <input class="outline-none" />\n</template>`;
  assert.equal(findOutlineNoneWithoutFocusRing(bare).length, 1, "没有 gosslan-field 的裸露 outline-none 仍必须报");
});

test("删掉 outline-none（改用全局焦点环）就通过", () => {
  const ok = `<template>
  <input class="w-full" />
  <div contenteditable="true" class="min-h-10"></div>
</template>`;
  assert.deepEqual(findOutlineNoneWithoutFocusRing(ok), []);
});

test("文件级逃生阀（`focus-ring-ok:file`）：菜单/对话框容器整文件跳过", () => {
  const withEscape = `<!-- focus-ring-ok:file -->
<template>
  <div role="menu" tabindex="-1" class="surface-float outline-none">…</div>
</template>`;
  assert.deepEqual(findOutlineNoneWithoutFocusRing(withEscape), []);
});

// ---------------- 元素级逃生阀（2026-09-16） ----------------
//
// 真实教训：`MessageComposer.vue` 因为「消息输入框不画焦点环」这**一个元素**的需求，
// 用了**文件级**逃生阀 ⇒ 整个文件（含其中的按钮等键盘可聚焦元素）一起失去本条保护；
// 更糟的是 `scripts/verify-guards.py` 里注入该文件的非空转用例退化成**空转**
// （改坏也不报），而项目里没有任何东西自动跑 verify-guards，所以一直没人发现。
// ⇒ 粒度必须能到元素，且元素级的豁免**绝不能**外溢到同文件的其它元素。

test("元素级逃生阀（`data-focus-ring-ok`）：豁免它自己那一个元素", () => {
  const src = `<template>
  <div data-focus-ring-ok class="surface-float outline-none">输入区</div>
</template>`;
  assert.deepEqual(findOutlineNoneWithoutFocusRing(src), []);
});

test("⚠️ 元素级逃生阀不得豁免同文件里的其它元素（粒度错的回归）", () => {
  // 这条同时钉住两个坑：
  //  ① 豁免不能外溢 —— 旁边的按钮没有被标记，必须照旧报出来；
  //  ② 令牌互不为子串 —— `data-focus-ring-ok` **含有** `focus-ring-ok` 子串，
  //     所以文件级判据不能还写成 `src.includes("focus-ring-ok")`，
  //     否则"只豁免一个元素"会被当成"整文件豁免"，这条断言会直接失败。
  const src = `<template>
  <div data-focus-ring-ok class="surface-float outline-none">输入区</div>
  <button class="h-8 w-8 outline-none"><X /></button>
</template>`;
  const issues = findOutlineNoneWithoutFocusRing(src);
  assert.equal(issues.length, 1, "被标记的那个元素豁免了，但旁边未标记的按钮必须报出来");
  assert.match(issues[0].message, /静默覆盖/);
});

test("注释里提到 outline-none 不算（只看真实 class 属性）", () => {
  const commentOnly = `<!-- 注意：不要在这里加 outline-none -->
<template>
  <input class="w-full" />
</template>`;
  assert.deepEqual(findOutlineNoneWithoutFocusRing(commentOnly), []);
});

// ---------------- ⑧ 小尺寸可交互元素必须有 tap-safe ----------------
//
// 真实情况（2026-09-12 复核）：35 个小尺寸可交互元素里仍有 8 处漏掉 `tap-safe` ——
// 包括移动端的返回键、删除「跨网段端点」的垃圾桶、自定义主题取色控件。
// 桌面鼠标点 28px 没问题，**手指点就容易不中或误触相邻项**（HIG 最小 44pt）。

test("复现真实缺陷：h-7 图标按钮没有 tap-safe → 报出", () => {
  const buggy = `<template>
  <button class="flex h-7 w-7 items-center justify-center" @click="remove()">
    <Trash2 />
  </button>
</template>`;
  const issues = findSmallTapTargets(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 2);
  assert.match(issues[0].message, /44×44pt/);
});

test("加了 tap-safe 就通过", () => {
  const ok = `<template>
  <button class="tap-safe flex h-7 w-7 items-center justify-center" @click="remove()">
    <Trash2 />
  </button>
</template>`;
  assert.deepEqual(findSmallTapTargets(ok), []);
});

test("达标的尺寸不算小（h-11 = 44px）", () => {
  const ok = `<template>
  <button class="flex h-11 w-11 items-center justify-center" @click="ok()">x</button>
</template>`;
  assert.deepEqual(findSmallTapTargets(ok), []);
});

test("不可交互的小元素不报（纯装饰）", () => {
  const decorative = `<template>
  <div class="h-6 w-6 rounded-full bg-primary"></div>
  <span class="h-5 w-5"><Check /></span>
</template>`;
  assert.deepEqual(findSmallTapTargets(decorative), []);
});

test("复现真实缺陷：h-4 w-4 的 span[role=button] 没有 tap-safe → 报出（2026-10-09 之前这档根本扫不到）", () => {
  const buggy = `<template>
  <span class="flex h-4 w-4 items-center justify-center" role="button" @click.stop="unpin()">x</span>
</template>`;
  const issues = findSmallTapTargets(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 2);
  assert.match(issues[0].message, /44×44pt/);
});

test("h-4 加了 tap-safe 就通过（口径放宽不等于把已有写法全判死）", () => {
  const ok = `<template>
  <span class="tap-safe flex h-4 w-4" role="button" @click.stop="unpin()">x</span>
</template>`;
  assert.deepEqual(findSmallTapTargets(ok), []);
});

test("带 @click 的非按钮小元素同样要 tap-safe", () => {
  const buggy = `<template>
  <div class="h-6 w-6 cursor-pointer" role="button" tabindex="0" @click="go()">x</div>
</template>`;
  assert.equal(findSmallTapTargets(buggy).length, 1);
});

test("tap-target-ok 逃生阀：整文件跳过", () => {
  const withEscape = `<!-- tap-target-ok -->
<template>
  <button class="h-6 w-6" @click="go()">x</button>
</template>`;
  assert.deepEqual(findSmallTapTargets(withEscape), []);
});

// ---------------- ⑨ as="template" 插槽不得有注释/多根节点 ----------------
//
// 真实事故（2026-09-12 用户实测）：点「+ → 添加好友」整个窗口卡死。根因是
// `BaseModal.vue` 在 `<TransitionChild as="template">` 的插槽里放了一条 HTML 注释：
// **dev 构建保留注释** ⇒ 插槽多出一个节点 ⇒ Headless UI 抛 "Passing props on template!"
// ⇒ Vue 渲染抛错后整个界面再也 patch 不动。生产构建会剥掉注释，所以只在 dev 复现。

test("复现真实缺陷：as=template 的插槽里有 HTML 注释 → 报出", () => {
  const buggy = `<template>
<TransitionRoot :show="open" as="template">
  <Dialog as="div">
    <TransitionChild as="template">
      <!-- 说明文字 -->
      <DialogPanel v-if="fullscreen">A</DialogPanel>
      <DialogPanel v-else>B</DialogPanel>
    </TransitionChild>
  </Dialog>
</TransitionRoot>
</template>`;
  const issues = findTemplateSlotIssues(buggy);
  assert.equal(issues.length, 1);
  assert.match(issues[0].message, /HTML 注释/);
  assert.match(issues[0].message, /卡死/);
});

test("注释移到组件外面就通过", () => {
  const ok = `<template>
<!-- 说明文字放在外面 -->
<TransitionRoot :show="open" as="template">
  <Dialog as="div"><TransitionChild as="template"><div /></TransitionChild></Dialog>
</TransitionRoot>
</template>`;
  assert.deepEqual(findTemplateSlotIssues(ok), []);
});

test("插槽里多个顶层节点 → 报出（同样会抛 template 错误）", () => {
  const buggy = `<template>
<Foo as="template">
  <div>A</div>
  <div>B</div>
</Foo>
</template>`;
  const issues = findTemplateSlotIssues(buggy);
  assert.equal(issues.length, 1);
  assert.match(issues[0].message, /顶层节点/);
});

test("单节点、嵌套里有注释都不算（只看直接插槽）", () => {
  const ok = `<template>
<Foo as="template">
  <div>
    <!-- 子元素内部的注释无妨 -->
    <span>x</span>
  </div>
</Foo>
</template>`;
  assert.deepEqual(findTemplateSlotIssues(ok), []);
});

test("v-if / v-else 链只算一个节点", () => {
  const ok = `<template>
<Foo as="template">
  <DialogPanel v-if="fullscreen">A</DialogPanel>
  <DialogPanel v-else>B</DialogPanel>
</Foo>
</template>`;
  assert.deepEqual(findTemplateSlotIssues(ok), []);
});

test("两个**独立**元素（没有 v-else 关系）仍然报出", () => {
  const buggy = `<template>
<Foo as="template">
  <div v-if="a">A</div>
  <div>B</div>
</Foo>
</template>`;
  assert.equal(findTemplateSlotIssues(buggy).length, 1);
});

test("普通组件（没有 as=template）里有注释不报", () => {
  const ok = `<template>
<div>
  <!-- 随便注释 -->
  <span>x</span>
</div>
</template>`;
  assert.deepEqual(findTemplateSlotIssues(ok), []);
});

// ---------------- 全库扫描：真实文件必须干净 ----------------

function collectVueFiles(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) collectVueFiles(full, out);
    else if (entry.name.endsWith(".vue")) out.push(full);
  }
  return out;
}

test("src 下所有小尺寸可交互元素都带 tap-safe", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findSmallTapTargets(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下元素点按目标过小：\n${bad.join("\n")}`);
});

test("默认头像（emoji）的 aria-hidden：漏写就报，写了就放行（夹具）", () => {
  const buggy = `<template><span class="gosslan-avatar-emoji text-sm" :data-len="3">KEEN</span></template>`;
  const fixed = `<template><span class="gosslan-avatar-emoji text-sm" :data-len="3" aria-hidden="true">KEEN</span></template>`;
  // 多行标签也要判得住（真实代码里一半是这种写法）
  const multilineFixed = `<template><span
  class="gosslan-avatar-emoji text-sm"
  aria-hidden="true"
>{{ x }}</span></template>`;
  const multilineBuggy = `<template><span
  class="gosslan-avatar-emoji text-sm"
  :title="n"
>{{ x }}</span></template>`;
  assert.equal(findAvatarFaceWithoutAriaHidden(buggy).length, 1, "漏写 aria-hidden 必须报");
  assert.deepEqual(findAvatarFaceWithoutAriaHidden(fixed), []);
  assert.deepEqual(findAvatarFaceWithoutAriaHidden(multilineFixed), []);
  assert.equal(findAvatarFaceWithoutAriaHidden(multilineBuggy).length, 1, "多行标签同样要判得住");
});

test("src 下所有默认头像都对读屏隐藏", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const bad: string[] = [];
  let seen = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    seen += (src.match(/gosslan-avatar-emoji/g) ?? []).length;
    for (const issue of findAvatarFaceWithoutAriaHidden(src)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  // 判据不能空转。2026-10-29 审计 DUP-08 之后"十几处"这件事搬家了：画法只剩一个家，
  // 所以空转控制改成钉两件事 —— ① 那个家自己带 `aria-hidden`（它一丢，整站默认头像都会被念出来），
  // ② 真有 ≥12 个组件在用它（"家存在但没人接"是另一类静默失效）。
  const home = readFileSync(join(srcDir, "components", "ui", "AvatarBox.vue"), "utf8");
  assert.match(home, /class="gosslan-avatar-emoji" aria-hidden="true"/,
    "头像框那个家必须自己带 aria-hidden（丢了它，全站默认头像都会被读屏念出来）");
  const callSites = files.filter((x) => /<AvatarBox\b/.test(readFileSync(x, "utf8"))).length;
  assert.ok(callSites >= 12, `头像框的调用点只数到 ${callSites} 个 ⇒ 那个家没被接上，或扫描失效`);
  assert.ok(seen >= 1, `只扫到 ${seen} 处默认头像，扫描口径疑似失效`);
  assert.deepEqual(bad, [], `以下默认头像会被读屏念出来：\n${bad.join("\n")}`);
});

test("src 下所有 as=template 的插槽都干净（无注释、单节点）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findTemplateSlotIssues(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下 as="template" 插槽有问题：\n${bad.join("\n")}`);
});

test("src 下所有 outline-none 都自带焦点指示", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findOutlineNoneWithoutFocusRing(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下元素关掉了焦点指示却没有替代：\n${bad.join("\n")}`);
});

test("src 下所有可点击元素都能用键盘触发（含 ⑥ 补上的那一半：role 不给可聚焦性）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  let seen = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    seen += countClickActionTags(src);
    for (const issue of findTappableWithoutKeyboard(src)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  // 分母必须自己说话：一个"非交互标签 + 动作 @click"都看不见时，这条判据（尤其新加的那一半）就是空转。
  assert.ok(seen >= 6, `全 src 只数到 ${seen} 个"非交互标签 + 动作 @click" ⇒ 判据大概已经看不见东西了`);
  assert.deepEqual(bad, [], `以下元素能点但键盘够不着：\n${bad.join("\n")}`);
  console.log(`· N19 真实树分母：${files.length} 份 .vue / ${seen} 个可点击的非交互标签，键盘入口全都齐（含 role 无 tabindex 那一型）`);
});

test("N19：.kb-reveal 那一家缺任一份都要报（拿真实 style.css 做两处单点删改）", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8");
  assert.deepEqual(checkStyleCascade(css), [], "现树那份 style.css 必须两条都满足");
  // ① 删掉触屏兜底那份 ⇒ 报（手机上那颗操作看不见也点不着）
  const noTouch = css.replace(/\n\s*\/\* 上面那一家的触屏档[^]*?\*\/\n\s*\.kb-reveal \{\n\s*opacity: 1;\n\s*pointer-events: auto;\n\s*\}/, "");
  assert.notEqual(noTouch, css, "反面用例的锚点没找到 ⇒ 这条用例本身是空转");
  assert.match(checkStyleCascade(noTouch).map((i) => i.message).join("\n"), /没有\*\*兜底那份/);
  // ② 只留块内那一份（把块外基础那条删掉）⇒ 基础那份落到块内 ⇒ 报"基础规则写在 (hover:none) 之内"
  const baseAt = css.indexOf(".kb-reveal {");
  const onlyInside = css.slice(0, baseAt) + css.slice(css.indexOf("}", baseAt) + 1);
  assert.match(checkStyleCascade(onlyInside).map((i) => i.message).join("\n"), /基础\*\*规则写在 @media \(hover: none\) 之内/);
});

test("src 下所有 .vue 的悬停揭示都带了触屏兜底", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findHoverRevealIssues(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `发现缺少触屏兜底的悬停揭示：\n${bad.join("\n")}`);
});

test("src 下所有 .vue 的截断文本都带了 title / aria-label", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findTruncationWithoutTitle(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `发现被截断却没有 title 的文本：\n${bad.join("\n")}`);
});

// 用户 2026-10-23：群公告里打一串数字 ⇒ 横向滚动条。`whitespace-pre-wrap` 只保留换行、
// 仍按**词**断行，一整串数字是一个词 ⇒ 撑出容器；外层 `overflow-y:auto` 又会让 overflow-x
// 算成 auto ⇒ 长出横向条。这条判据盯的就是「pre-wrap 却没配断词」这个形状。
test("whitespace-pre-wrap 必须配强制断词（长数字/URL 不许撑出横向滚动条）", () => {
  const buggy = `<template><p class="whitespace-pre-wrap px-3 py-2 text-sm">{{ text }}</p></template>`;
  const issues = findPreWrapWithoutBreak(buggy);
  assert.equal(issues.length, 1, "只写 pre-wrap、没有断词 ⇒ 必须报一条");
  assert.match(issues[0].message, /横向滚动条|断词/);

  // 三种断词出口各认一次（少认一种就是下一次换写法时静默漏掉）
  for (const exit of ["break-words", "break-all", "break-anywhere"]) {
    assert.deepEqual(
      findPreWrapWithoutBreak(`<template><p class="whitespace-pre-wrap ${exit}">{{ t }}</p></template>`),
      [],
      `断词出口 ${exit} 必须被认成已处理`,
    );
  }
  // 内联 :style 的 word-break 也是出口
  assert.deepEqual(
    findPreWrapWithoutBreak(
      `<template><div class="whitespace-pre-wrap" :style="{ wordBreak: 'break-word' }">{{ t }}</div></template>`,
    ),
    [],
    "内联 word-break 写法不该误伤",
  );

  const fixed = `<template><p class="whitespace-pre-wrap break-words px-3 py-2">{{ t }}</p></template>`;
  assert.deepEqual(findPreWrapWithoutBreak(fixed), []);

  // 注释里提一句不能让护栏报红（与本仓其它 class 判据同口径）
  const commentOnly = `<script setup>
/** 这里原来漏了 whitespace-pre-wrap，后来补上的 */
</script>
<template><p>{{ t }}</p></template>`;
  assert.deepEqual(findPreWrapWithoutBreak(commentOnly), [], "注释里的类名不算挂上了类");

  const optedOut = `<template><!-- prewrap-break-ok：代码块按横向滚动设计 -->
    <pre class="whitespace-pre-wrap">{{ code }}</pre></template>`;
  assert.deepEqual(findPreWrapWithoutBreak(optedOut), [], "逃生阀整文件跳过");

  // 正控：往**真实组件**里注入一处，证明扫描器读的是真模板而不是只判假字符串
  const srcDir = join(import.meta.dirname, "..");
  const real = readFileSync(join(srcDir, "components", "GroupMemberPanel.vue"), "utf8");
  const mutated = real.replace(
    '<div class="mb-1.5 flex items-baseline justify-between gap-2">',
    '<div class="whitespace-pre-wrap mb-1.5 flex items-baseline justify-between gap-2">',
  );
  assert.notEqual(mutated, real, "注入锚点漂了：GroupMemberPanel 的那一行改了");
  assert.equal(findPreWrapWithoutBreak(mutated).length, 1, "往真实组件里塞一处裸 pre-wrap 必须被报出");
});

test("src 下所有 .vue 的 whitespace-pre-wrap 都配了断词", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const bad: string[] = [];
  let preWrapSites = 0;
  for (const f of files) {
    const raw = readFileSync(f, "utf8");
    preWrapSites += countPreWrapSites(raw);
    for (const issue of findPreWrapWithoutBreak(raw)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  // 非空转下限：这条判据守的是一族站点，数量掉到 8 以下说明提取器或类名改了形状
  assert.ok(
    preWrapSites >= 8,
    `只认出 ${preWrapSites} 处 whitespace-pre-wrap（下限 8）⇒ 量具或写法变了形状，这条判据可能已空转`,
  );
  assert.deepEqual(bad, [], `发现 pre-wrap 却没有断词的文本：\n${bad.join("\n")}`);
});

// 用户 2026-10-23：「我发起的图片渲染失败，不应该有点击图片重新获取的功能」。
// 「重新获取」= 请对端按 cid 再发一份，这是**收件方**才成立的出口；自己发出去的那张图，
// 对端是接收方。这一条钉住两个出口都按 mine 分过叉（不是钉文案，文案改了它不该瞎红）。
test("向对端索取内容的两个出口都必须按 mine 分叉", () => {
  const srcDir = join(import.meta.dirname, "..");
  const bubble = readFileSync(join(srcDir, "components", "message", "MessageImageBubble.vue"), "utf8");
  const item = readFileSync(join(srcDir, "components", "MessageItem.vue"), "utf8");

  // 气泡那一支：emit("refetch") 必须被 mine 闸住，且**只此一处**出口
  const emits = [...bubble.matchAll(/\bemit\("refetch"\)/g)];
  assert.equal(emits.length, 1, "refetch 出口出现第二个家 ⇒ 闸就守不住了");
  assert.match(bubble, /if \(!props\.mine\) emit\("refetch"\)/, "气泡的 refetch 没有按 mine 分叉");
  // 反向：把闸摘掉，判据必须变红（证明它不是恒真）
  const unguarded = bubble.replace(/if \(!props\.mine\) emit\("refetch"\);/, 'emit("refetch");');
  assert.notEqual(unguarded, bubble, "变异锚点漂了");
  assert.ok(!/if \(!props\.mine\) emit\("refetch"\)/.test(unguarded), "摘掉闸后这条断言必须不再成立");

  // 「已被清理」那一格：文案与点击都分叉
  assert.match(item, /@click="mine \? undefined : refetchContent\(\)"/, "清理占位的点击没有按 mine 分叉");
  assert.match(item, /mine \? t\("msg\.imageCleanedMineHint"\) : t\("msg\.imageReRequest"\)/,
    "清理占位的第二行没有按 mine 分叉 ⇒ 自己发的图会写着「可向对方重新索取」");

  // 接线：气泡拿到没拿到 `mine` 是另一件事（组件里分叉对了、父组件不传就全是 false）。
  // 按**出现次数**钉：每一个 `<MessageImageBubble` 都必须带 `:mine="mine"`，
  // 少一个就等于那条消息永远按"对方"渲染（重新获取又冒出来）。
  const bubbles = [...item.matchAll(/<MessageImageBubble\b/g)].length;
  const mineBound = [...item.matchAll(/<MessageImageBubble\b[^>]*?:mine="mine"/g)].length;
  assert.ok(bubbles >= 2, `只找到 ${bubbles} 处 <MessageImageBubble ⇒ 锚点漂了`);
  assert.equal(mineBound, bubbles, `${bubbles} 处图片气泡里只有 ${mineBound} 处传了 :mine`);
});

// 用户 2026-10-23：「聊天界面点我自己的头像也可以进入自己的资料页面」。
// 原来那一支是 `senderId === 自己 ⇒ return`（点了没反应）。这条钉住"自己那条分支必须走路由"，
// 而不是只钉"函数里出现过 profile 这个词"。
test("点自己的头像会进入资料页（不是 return 掉）", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "ChatWindow.vue"),
    "utf8",
  );
  // 2026-11-16：这段逻辑抽到了 `composables/useOpenProfile.ts`（**全应用一个入口**，
  // 免得别处只能层层 emit、于是「点了没反应」）⇒ 判据跟着搬。
  const fn = /function openSenderProfile\(senderId: string\) \{([\s\S]*?)\n\}/.exec(src);
  assert.ok(fn, "openSenderProfile 不见了（改名就重钉这条）");
  assert.match(fn[1], /openProfile\(senderId\)/, "ChatWindow 的头像没有走统一的那个入口");
  const comp = readFileSync(
    join(import.meta.dirname, "..", "composables", "useOpenProfile.ts"),
    "utf8",
  );
  assert.ok(
    !/id === app\.device\?\.device_id\) return;/.test(comp),
    "自己那一支又被 return 掉了 ⇒ 点自己头像没反应",
  );
  assert.match(comp, /id === app\.device\?\.device_id[\s\S]{0,240}?pushRoute\(router, \{ name: app\.isMobile \? "profile" : "settings" \}\)/,
    "自己那一支没有跳到资料页（移动端 profile / 桌面 settings）");
});
// 原生 <select> 已迁到 Reka。正控用**真实组件**注入，证明扫描器确实读的是模板：
// 只判一句假字符串的话，模板抽取写错了也照样绿。
test("原生 <select> 不得回到模板；真实组件注入必须报（正控）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const real = readFileSync(join(srcDir, "components", "settings", "AppearanceSection.vue"), "utf8");
  const mutated = real.replace("<template>", '<template>\n  <select v-model="x" />');
  assert.equal(findNativeSelect(mutated).length, 1, "往真实组件模板里塞一个原生 select 必须被报出");

  const commentOnly = `<script setup>
/** 为什么不用原生 \`<select>\`：弹出层不受主题控制 */
</script>
<template>
  <SettingsSelect />
</template>`;
  assert.deepEqual(findNativeSelect(commentOnly), [], "script 里的说明文字不算标签");

  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findNativeSelect(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `模板里还有原生 select：\n${bad.join("\n")}`);
});

// v-html 是唯一的 HTML 注入面：只允许已登记的"构造即转义"的渲染器。
// 正控用真实组件注入，证明扫描器读的是模板；实现侧的转义锚点也必须还在。
test("v-html 只出现在已登记的安全组件；新增位置必须登记（正控）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const hits: { file: string; line: number; expr: string }[] = [];
  for (const f of files) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    for (const s of findVHtmlSinks(readFileSync(f, "utf8"))) hits.push({ file: rel, ...s });
  }
  const filesWith = [...new Set(hits.map((h) => h.file))].sort();
  assert.deepEqual(
    filesWith,
    [...V_HTML_ALLOWED].sort(),
    `v-html 出现位置变了（新增必须证明输入已转义并登记）：\n${JSON.stringify(hits, null, 2)}`,
  );
  for (const h of hits) {
    if (h.file.endsWith("LogRows.vue")) {
      assert.match(h.expr, /^v\.row\./, `日志行必须是 highlightText 生成的 row.*：${h.expr}`);
    } else if (h.file.endsWith("MarkdownText.vue")) {
      assert.equal(h.expr, "html", "更新说明只允许渲染 renderNotesMarkdown（marked + DOMPurify）的产物");
    } else if (h.file.endsWith("CodeBlock.vue")) {
      assert.equal(h.expr, "html", "代码块只允许渲染 hljs/escapeHtml 生成的 html");
    } else if (h.file.endsWith("MessageTextBubble.vue")) {
      assert.equal(
        h.expr,
        "renderBotMessage(content, 'markdown')",
        "机器人正文只允许渲染 renderBotMessage 的产物（marked + DOMPurify 白名单）",
      );
    } else if (h.file.endsWith("MessageTextBubble.vue")) {
      assert.equal(
        h.expr,
        "renderBotMessage(content, 'markdown')",
        "机器人正文只允许渲染 renderBotMessage 的产物（marked + DOMPurify 白名单）",
      );
    }
  }
  // 转义锚点少一个，上面那份清单就只是"文件名对上了"，这里把实现也钉住。
  assert.match(readFileSync(join(srcDir, "utils", "highlight.ts"), "utf8"), /escHtml\(part\)/);
  const codeBlock = readFileSync(join(srcDir, "components", "CodeBlock.vue"), "utf8");
  assert.match(
    codeBlock,
    /import \{ escHtml \} from "@\/utils\/highlight"/,
    "CodeBlock 的纯文本回退必须用公共 escHtml（不许再私有一份只转 &<> 的副本）",
  );
  assert.match(codeBlock, /escHtml\(props\.code\)/);
  assert.match(readFileSync(join(srcDir, "components", "LogViewer.vue"), "utf8"), /highlightText\(l\.message/);

  // 正控：往真实组件模板里注入一个未登记的 v-html，必须被读出来
  const injected = readFileSync(join(srcDir, "components", "TitleBar.vue"), "utf8")
    .replace("</template>", '<div v-html="content"></div></template>');
  assert.deepEqual(findVHtmlSinks(injected).map((s) => s.expr), ["content"]);
});

test("文本气泡排版与虚拟列表高度度量一致（leading-* ↔ TEXT_LINE_RATIO / py-* ↔ TEXT_BUBBLE_PADDING）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const bubble = readFileSync(join(srcDir, "components", "message", "MessageTextBubble.vue"), "utf8");
  const metrics = readFileSync(join(srcDir, "utils", "previewMetrics.ts"), "utf8");
  const issues = checkBubbleMetricsCoupling(bubble, metrics);
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

test("触屏命中扩展类直接声明 position → 报出（会盖掉组件的 absolute）", () => {
  // 复现真实缺陷：安卓端「回到最新」按钮是 `tap-safe absolute bottom-4 right-5`，
  // 而 .tap-safe{position:relative} 与 .absolute 特异性相同、本文件更靠后 ⇒ 定位被覆盖。
  const buggy = `
@tailwind utilities;
@media (pointer: coarse) {
  .tap-safe { position: relative; }
  .tap-safe::after { content: ""; position: absolute; inset: -8px 0; }
}
`;
  const issues = checkStyleCascade(buggy);
  assert.ok(
    issues.some((i) => i.message.includes("pointer: coarse")),
    `应当报出触屏块里的 position 覆盖，实际：${JSON.stringify(issues)}`,
  );
});

test("用 :where() 压到 0 特异性 → 通过", () => {
  const fixed = `
@tailwind utilities;
@media (pointer: coarse) {
  :where(.tap-safe) { position: relative; }
  :where(.tap-safe)::after { content: ""; position: absolute; inset: -8px 0; }
}
`;
  const issues = checkStyleCascade(fixed).filter((i) => i.message.includes("pointer: coarse"));
  assert.deepEqual(issues, [], issues.map((i) => i.message).join("\n"));
});

test("真实的 src/style.css 级联顺序正确", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8");
  const issues = checkStyleCascade(css);
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

test("未读徽标只有 UnreadBadge.vue 一处实现，且保留了垂直居中补偿", () => {
  const srcDir = join(import.meta.dirname, "..");
  const badgePath = join(srcDir, "components", "UnreadBadge.vue");
  const files = collectVueFiles(srcDir);

  const bad: string[] = [];
  for (const f of files) {
    if (f === badgePath) continue;
    for (const issue of findHandWrittenBadges(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `发现有手写的未读徽标：\n${bad.join("\n")}`);

  const issues = checkUnreadBadgeComponent(readFileSync(badgePath, "utf8"));
  assert.deepEqual(issues, [], issues.map((i) => i.message).join("\n"));
});

// ---------------- ⑧ 聊天区「文本选择」契约 ----------------

test("复现历史缺陷：气泡根不可选 / 表情可拖 → 报出", () => {
  const buggy = {
    textBubble: `
      <div class="group relative px-3 py-1.5">
        <div class="whitespace-pre-wrap">{{ body }}</div>
        <img :src="emoji" class="emoji-img" />
      </div>`,
    avatar: `<img :src="avatar" class="h-full w-full object-cover" />`,
    messageItem: `<div @touchmove="cancelLongPress"></div>`,
    app: `window.addEventListener("contextmenu", (e) => e.preventDefault());`,
    // 旧写法：把截断后的字符串当 DOM 文本渲染 ⇒ 选中复制拿到残缺 URL（用户 2026-09-16 报的缺陷）
    linkText: `<a :href="href">{{ displayUrl(label) }}</a>`,
    css: `
.gosslan-avatar-box { container-type: inline-size; }
.emoji-img { display: inline-block; }
.gosslan-selectable { user-select: text; }
.gosslan-url-mid { display: none; }
.gosslan-url-dots { }`,
  };
  const issues = checkSelectionContract(buggy);
  const msgs = issues.map((i) => i.message).join("\n");
  assert.ok(msgs.includes("gosslan-selectable"), msgs);
  assert.ok(msgs.includes("select-text"), msgs);
  assert.ok(msgs.includes("emoji-img"), msgs);
  assert.ok(msgs.includes("user-select: none"), msgs);
  assert.ok(msgs.includes("onTouchMove"), msgs);
  assert.ok(msgs.includes("contextmenu"), msgs);
  assert.ok(msgs.includes("font-size: 0"), msgs);
  assert.ok(msgs.includes("background-image"), msgs);
  assert.ok(msgs.includes("MessageLinkText"), msgs);
  assert.ok(msgs.includes("quote-block"), msgs);
});

test("引用块可选性：漏掉任一半边 → 报出", () => {
  const base = {
    textBubble: `<div class="gosslan-bubble-text select-text"><div class="gosslan-selectable">
      <img class="emoji-img" draggable="false" /></div></div>`,
    avatar: `<img class="h-full w-full object-cover" draggable="false" />`,
    messageItem: `<div @touchmove="onTouchMove"></div>`,
    app: `const sel = window.getSelection();`,
    linkText: `<a><span>{{ parts.head }}</span><span class="gosslan-url-mid">{{ parts.mid }}</span><span class="gosslan-url-dots"></span><span>{{ parts.tail }}</span></a>`,
  };
  const common = `
.gosslan-avatar-box { user-select: none; }
.emoji-img { -webkit-user-drag: none; }
.gosslan-selectable { -webkit-touch-callout: default; }
.gosslan-url-mid { font-size: 0; }
.gosslan-url-dots { background-image: radial-gradient(circle, red, blue); }`;

  // 半边 A：只有 .quote-block 可选中，触屏那条缺失 ⇒ 引用块在手机上永远可拖选
  const noTouchGuard = checkSelectionContract({
    ...base,
    css: `${common}\n.quote-block { user-select: text; }`,
  });
  assert.match(noTouchGuard.map((i) => i.message).join("\n"), /弹不出消息菜单/);

  // 半边 B：只有触屏禁用，没把 <button> 的 none 覆盖回来 ⇒ 全选复制丢引用头
  const noSelectable = checkSelectionContract({
    ...base,
    css: `${common}\n.gosslan-bubble-text:not(.gosslan-selecting) .quote-block { user-select: none; }`,
  });
  assert.match(noSelectable.map((i) => i.message).join("\n"), /缺少 `user-select: text`/);
});

test("链接省略号的 DOM 顺序被打乱 / 夹了空白 → 报出", () => {
  const base = {
    textBubble: `<div class="gosslan-bubble-text select-text"><div class="gosslan-selectable">
      <img class="emoji-img" draggable="false" /></div></div>`,
    avatar: `<img class="h-full w-full object-cover" draggable="false" />`,
    messageItem: `<div @touchmove="onTouchMove"></div>`,
    app: `const sel = window.getSelection();`,
    css: `
.gosslan-avatar-box { user-select: none; }
.emoji-img { -webkit-user-drag: none; }
.gosslan-selectable { -webkit-touch-callout: default; }
.gosslan-url-mid { font-size: 0; }
.gosslan-url-dots { background-image: radial-gradient(circle, currentColor 1px, transparent 1px); }
.quote-block { user-select: text; }
.gosslan-bubble-text:not(.gosslan-selecting) .quote-block { user-select: none; }`,
  };
  // mid 跑到 tail 后面：拼回去就成了 head+tail+mid，URL 顺序错乱
  const swapped = checkSelectionContract({
    ...base,
    linkText: `<a><span>{{ parts.head }}</span><span>{{ parts.tail }}</span><span class="gosslan-url-dots"></span><span class="gosslan-url-mid">{{ parts.mid }}</span></a>`,
  });
  assert.match(swapped.map((i) => i.message).join("\n"), /DOM 顺序被打乱/);

  // span 之间夹了换行：空白文本节点会进选区，复制出的 URL 中间多空格
  const spaced = checkSelectionContract({
    ...base,
    linkText: `<a>
      <span>{{ parts.head }}</span>
      <span class="gosslan-url-mid">{{ parts.mid }}</span>
      <span class="gosslan-url-dots"></span>
      <span>{{ parts.tail }}</span>
    </a>`,
  });
  assert.match(spaced.map((i) => i.message).join("\n"), /夹了空白/);

  // 省略号里写了文本
  const dotted = checkSelectionContract({
    ...base,
    linkText: `<a><span>{{ parts.head }}</span><span class="gosslan-url-mid">{{ parts.mid }}</span><span class="gosslan-url-dots">…</span><span>{{ parts.tail }}</span></a>`,
  });
  assert.match(dotted.map((i) => i.message).join("\n"), /省略号 span 里带了文本/);
});

/** 真实源码那五份 + 一份可替换的 css（两条判据都要在**真实文件**上做减法，合成夹具证明不了真树）。 */
function realSelectionSources(css: string) {
  const srcDir = join(import.meta.dirname, "..");
  return {
    textBubble: readFileSync(join(srcDir, "components", "message", "MessageTextBubble.vue"), "utf8"),
    avatar: readFileSync(join(srcDir, "components", "message", "MessageAvatar.vue"), "utf8"),
    messageItem: readFileSync(join(srcDir, "components", "MessageItem.vue"), "utf8"),
    app: readFileSync(join(srcDir, "..", "src", "App.vue"), "utf8"),
    linkText: readFileSync(join(srcDir, "components", "message", "MessageLinkText.vue"), "utf8"),
    css,
  };
}

test("修好之后通过（真实的 6 个源码文件）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const issues = checkSelectionContract(realSelectionSources(css));
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

test("文本选择默认方向：在真实 style.css 上做减法 → 两半各自点名", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  // 摘掉"根元素默认不可选"那一条（连注释一起摘，避免留下 `html {` 的字面量）
  const noDefault = css.replace(/html\s*\{[^}]*user-select:\s*none[^}]*\}/, "");
  assert.notEqual(noDefault, css, "锚点没命中：根上那条 `html { user-select: none }` 变了形状");
  assert.match(
    checkSelectionContract(realSelectionSources(noDefault)).map((i) => i.message).join("\n"),
    /根元素（html \/ :root）缺少 `user-select: none`/,
  );
  // 摘掉"可编辑控件开回来"那一条
  const noEditable = css.replace(
    /input\s*,\s*textarea\s*,\s*select\s*,\s*\[contenteditable\][^{]*\{[^}]*user-select:\s*text[^}]*\}/,
    "",
  );
  assert.notEqual(noEditable, css, "锚点没命中：`input/textarea/select/[contenteditable]` 那条开回规则变了形状");
  assert.match(
    checkSelectionContract(realSelectionSources(noEditable)).map((i) => i.message).join("\n"),
    /没有单独开回 `user-select: text`/,
  );
});

/**
 * `@media <条件> { … }` 的**全部**段落正文（同一条件在样式表里可能有多段，只取第一段＝漏检）。
 *
 * ⚠️ 先剥注释：style.css 里那些说明文字**反复点到**这些类名，不剥就会读到判据自己那段注释
 *   里的字面量（本仓在"提取器会读注释"上翻过车），也会读到隔壁那条规则的说明。
 */
function mediaBlocksOf(css: string, cond: string): string[] {
  const stripped = css.replace(/\/\*[\s\S]*?\*\//g, " ");
  const out: string[] = [];
  let from = 0;
  for (;;) {
    const at = stripped.indexOf(`@media ${cond}`, from);
    if (at < 0) return out;
    const open = stripped.indexOf("{", at);
    if (open < 0) return out;
    let depth = 0;
    let i = open;
    for (; i < stripped.length; i += 1) {
      const ch = stripped[i];
      if (ch === "{") depth += 1;
      else if (ch === "}") {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    out.push(stripped.slice(open + 1, i));
    from = i + 1;
  }
}

test("卡片文字的选字只开桌面档：fine 开、coarse 一处不开、两个组件挂对、click 认得划选", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const FINE_RULE = /\.gosslan-card-text\s*\{[^}]*user-select:\s*text/;
  const fine = mediaBlocksOf(css, "(pointer: fine)");
  assert.ok(fine.length >= 1, "锚点没命中：style.css 里没有 `@media (pointer: fine)` 那一段（形状变了？）");
  assert.ok(fine.some((b) => FINE_RULE.test(b)),
    "`.gosslan-card-text` 没在 fine 那一段里开回 user-select:text ⇒ 桌面划不中卡片文字");
  // 穷举：coarse 的段落**每一段**都不许出现它 —— 那个类走的是 `.gosslan-selectable`，
  // 而它是触屏长按让路给原生选字的落点标记（shouldStartLongPress 的 hitSelectable），
  // 一旦在 coarse 里开着，长按任务卡/文件卡就弹不出操作面板。
  for (const block of mediaBlocksOf(css, "(pointer: coarse)")) {
    assert.doesNotMatch(block, /gosslan-card-text/,
      "触屏那档不许开 `.gosslan-card-text` —— 开了等于把长按面板的落点让给系统选区");
  }
  // 减法：把 fine 挪成 coarse ⇒ 两半各自必须翻脸（证明两格都承重，不是各写一句漂亮话）。
  const moved = css.replace("@media (pointer: fine)", "@media (pointer: coarse)");
  assert.notEqual(moved, css, "锚点没命中：那条 fine 规则改了形状");
  assert.ok(mediaBlocksOf(moved, "(pointer: coarse)").some((b) => /gosslan-card-text/.test(b)),
    "减法没生效：改成 coarse 之后应当被上面那条 doesNotMatch 抓到");
  assert.ok(!mediaBlocksOf(moved, "(pointer: fine)").some((b) => FINE_RULE.test(b)),
    "减法没生效：fine 那一段挪走之后不该再算开启");

  const card = readFileSync(join(import.meta.dirname, "..", "components", "TodoCardBubble.vue"), "utf8");
  const file = readFileSync(
    join(import.meta.dirname, "..", "components", "message", "MessageFileBubble.vue"), "utf8",
  );
  for (const [name, src] of [["TodoCardBubble.vue", card], ["MessageFileBubble.vue", file]] as const) {
    assert.ok(/class="gosslan-card-text/.test(src), `${name}：卡片文字没挂 .gosslan-card-text`);
    assert.ok(!src.includes("gosslan-selectable"),
      `${name}：不该改用 .gosslan-selectable —— 那个类在触屏下把长按让给原生选字，操作面板就没了`);
  }
  // 划选结束那一下浏览器照样发 click，而两张卡的**根部整块可点**（打开面板 / 打开文件）⇒
  // 必须认"这次是划选不是打开"。判据用 selectionTextWithin（选区与该元素相交才算），
  // 不是 hasTextSelection()：后者会把"别处还留着选区、这次真想点开"一起吞掉。
  assert.ok(/@click="openPanel"/.test(card)
    && /function openPanel\(e: MouseEvent\) \{[\s\S]{0,600}?selectionTextWithin\(card\)/.test(card),
    "TodoCardBubble：openPanel 没认划选 ⇒ 划一下描述就把群任务面板弹了出来");
  assert.ok(/@click="onCardClick"/.test(file)
    && /function onCardClick\(e: MouseEvent\) \{[\s\S]{0,400}?selectionTextWithin\(card\)/.test(file),
    "MessageFileBubble：根部没走 onCardClick（或它没认划选）⇒ 划一下文件名就把文件打开了");
  console.log("· 卡片文字选字：fine 段 1 条开启 + coarse 段全部不含 + 两组件挂对 + 两处 click 认划选");
});

// ---------------- ⑨ 文本输入类的焦点提示：不许画外圈方框 ----------------
//
// 真实反馈（用户 2026-09-16）：「整个应用的输入框在焦点态会默认有个主题色的方框，很难看」。
// 根因见 `checkTextFieldFocusRing` —— 浏览器对 input/textarea/select/[contenteditable]
// 把 `:focus-visible` 判成**恒成立**，所以全局那条 2px 外圈方框会在**每次点击输入框**时出现。
// 这条护栏盯的是"改回去"：全局环里再加回输入类、或删掉替代的边线提示。

const BUGGY_FOCUS_CSS = `
:where(button, a, input, textarea, select, [tabindex], [contenteditable]):focus-visible {
  outline: 2px solid var(--gosslan-focus-ring);
  outline-offset: 1px;
}
`;

const FIXED_FOCUS_CSS = `
:where(button, a, [tabindex]):focus-visible {
  outline: 2px solid var(--gosslan-focus-ring);
  outline-offset: 1px;
}
input:focus,
textarea:focus,
select:focus {
  border-color: var(--gosslan-primary);
}
.gosslan-composer:focus-within {
  border-color: var(--gosslan-primary);
}
`;

test("复现真实反馈：全局焦点环含文本输入类 → 报出（并指到那一行）", () => {
  // 这个夹具只有"改坏"的那一条规则（故意不带替代提示），所以只断言**方框**这条判据。
  const issues = checkTextFieldFocusRing(BUGGY_FOCUS_CSS, "gosslan-composer");
  const rings = issues.filter((i) => /选择器里不该有文本输入类/.test(i.message));
  assert.equal(rings.length, 1, "全局环含文本输入类必须报一次");
  assert.match(rings[0].message, /点一下/, "要说清「点一下就出现」这个关键点");
  assert.equal(rings[0].line, 2, "应指到那条 :focus-visible 规则所在行");
});

test("修好之后不再报（边线级提示 + 卡片钩子都在）", () => {
  assert.deepEqual(checkTextFieldFocusRing(FIXED_FOCUS_CSS, "gosslan-composer"), []);
});

test("删掉替代提示就报（去掉外圈方框≠可以没有焦点提示）", () => {
  const noFieldRule = FIXED_FOCUS_CSS.replace(/input:focus,[\s\S]*?\}\n/, "");
  const issues = checkTextFieldFocusRing(noFieldRule, "gosslan-composer");
  assert.ok(
    issues.some((i) => /找不到文本输入类的焦点提示规则/.test(i.message)),
    "少了边线级提示必须报（WCAG 2.4.7）",
  );
});

test("消息输入框卡片钩子被摘掉也报（编辑区自己不能画框）", () => {
  const issues = checkTextFieldFocusRing(FIXED_FOCUS_CSS, "relative rounded-md border");
  assert.ok(
    issues.some((i) => /gosslan-composer/.test(i.message)),
    "卡片少了钩子 ⇒ 消息输入框完全没有焦点提示，必须报",
  );
});

test("真实的 style.css + MessageComposer.vue 通过", () => {
  const srcDir = join(import.meta.dirname, "..");
  const issues = checkTextFieldFocusRing(
    readFileSync(join(srcDir, "style.css"), "utf8"),
    readFileSync(join(srcDir, "components", "chat", "MessageComposer.vue"), "utf8"),
  );
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

// 反例自证（2026-11-05）：把规则体改回空 `{ }`，判据必须报红 ——
// 这正是修复前的真实形状（选择器在、护栏曾一直是绿的）。
test("反例：焦点规则体留空 → 报红（修复前就是这么写空的）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8").replace(
    /(input[^,{}]*:focus[\s\S]{0,200}?select:focus\s*\{)[^{}]*\}/,
    "$1}",
  );
  const issues = checkTextFieldFocusRing(css, "gosslan-composer");
  assert.ok(
    issues.some((i) => /规则体是空的/.test(i.message)),
    "空的焦点规则必须报红 —— 否则「焦点可见」这条判据等于空转",
  );
});

test("反例：输入框聚焦重新叠 inset 内描边 → 报红（搜索壳会套第二个矩形）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8").replace(
    /(input[^,{}]*:focus[\s\S]{0,200}?select:focus\s*\{[^{}]*?)\}/,
    "$1  box-shadow: inset 0 0 0 1px var(--gosslan-primary);\n}",
  );
  const issues = checkTextFieldFocusRing(css, "gosslan-composer");
  assert.ok(
    issues.some((i) => /box-shadow: inset/.test(i.message)),
    "重新叠 inset 阴影必须报红 —— 否则 2026-12-17 的搜索框双框缺陷会回归",
  );
});

// ---------------- ②b 不透明表面：定义 + 退役材质反例 ----------------

function opaqueSurfaceSources() {
  const root = join(import.meta.dirname, "..");
  const runtimeSources: Record<string, string> = {};
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.(?:ts|vue)$/.test(e.name) && !e.name.endsWith(".test.ts")) {
        const rel = full.slice(root.length + 1).replaceAll("\\", "/");
        if (rel === "utils/designGuards.ts" || rel === "utils/designGuards/surface.ts") continue;
        runtimeSources[rel] = readFileSync(full, "utf8");
      }
    }
  };
  walk(root);
  return {
    css: readFileSync(join(root, "style.css"), "utf8"),
    runtimeSources,
    bootSource: runtimeSources["boot/boot.ts"] ?? "",
    settingsSource: readFileSync(join(root, "..", "src-tauri", "src", "commands", "settings.rs"), "utf8"),
  };
}

test("OS：现树三档不透明 surface + 零退役运行时 → 0 条报红", () => {
  const src = opaqueSurfaceSources();
  assert.ok(Object.keys(src.runtimeSources).length > 100, "运行时源码分母过小，禁止空扫");
  assert.deepEqual(checkOpaqueSurfaces(src), [], checkOpaqueSurfaces(src).map((i) => `L${i.line} ${i.message}`).join("\n"));
  for (const name of ["ambient.ts", "ambientCapability.ts", "ambientProbe.ts", "ambient.test.ts", "reducedTransparency.ts", "reducedTransparency.test.ts"]) {
    assert.equal(existsSync(join(import.meta.dirname, name)), false, `${name} 退役文件必须删除`);
  }
  assert.equal(existsSync(join(import.meta.dirname, "..", "assets", "ambient-noise.png")), false, "ambient 噪点资源必须删除");
});

test("OS-01 反例：重新加入 ambient CSS 必须红", () => {
  const src = opaqueSurfaceSources();
  const issues = checkOpaqueSurfaces({ ...src, css: `${src.css}\n.ambient { position: fixed; }\n` });
  assert.ok(issues.some((i) => i.message.includes("OS-01") && i.message.includes("ambient")));
});

test("OS-01 反例：重新加入玻璃 token / backdrop blur 必须红", () => {
  const src = opaqueSurfaceSources();
  for (const css of [
    `${src.css}\n:root { --gosslan-glass-1-bg: rgba(255,255,255,.5); }\n`,
    `${src.css}\n.surface-float { backdrop-filter: blur(12px); }\n`,
  ]) {
    assert.ok(checkOpaqueSurfaces({ ...src, css }).some((i) => i.message.includes("OS-01")));
  }
});

test("OS-02 反例：删除 surface 锚点必须红", () => {
  const src = opaqueSurfaceSources();
  const css = src.css.replace(".surface-float {", ".surface-float-off {");
  assert.notEqual(css, src.css, "surface-float 锚点没命中");
  assert.ok(checkOpaqueSurfaces({ ...src, css }).some((i) => i.message.includes("OS-02") && i.message.includes("surface-float")));
});

test("OS-04/05 反例：启动装配重新安装 ambient 必须红", () => {
  const src = opaqueSurfaceSources();
  const bootSource = `${src.bootSource}\nimport { installAmbient } from "@/utils/ambient";\ninstallAmbient();\n`;
  assert.ok(checkOpaqueSurfaces({ ...src, bootSource, runtimeSources: { ...src.runtimeSources, "boot/boot.ts": bootSource } })
    .some((i) => i.message.includes("OS-04") || i.message.includes("OS-05")));
});

test("OS-04 反例：运行时源码集合变空必须红", () => {
  const src = opaqueSurfaceSources();
  assert.ok(checkOpaqueSurfaces({ ...src, runtimeSources: {} }).some((i) => i.message.includes("OS-04")));
});

test("OS-06 反例：Rust 设置重新持久化 ambient 必须红", () => {
  const src = opaqueSurfaceSources();
  const settingsSource = `${src.settingsSource}\npub ambient_motion: Option<String>,\n`;
  assert.ok(checkOpaqueSurfaces({ ...src, settingsSource }).some((i) => i.message.includes("OS-06")));
});

// ---------------- ⑫ 浮层 z 序阶梯：弹窗必须盖住整页下钻页，但不能盖住菜单/预览/toast ----------------
//
// 真实缺陷（用户 2026-09-21，**只在移动端**）：`BaseModal` 原先写 `z-50`，而 HeadlessUI 的
// `Dialog` 会把自己挂到 `<body>` 下的 `#headlessui-portal-root`（即 z 是在**文档根层级**上比的，
// 不是留在调用者子树里比的）。移动端的整页下钻页是 `MobilePageFrame` 的 `fixed inset-0 z-[60]`
// ⇒ z-50 的弹窗被整页盖在后面：**DOM 里有、屏幕上看不见**，用户看到的就是「点了没反应」。
// 这类退化没有任何运行时报错、桌面上也完全正常，只能静态钉住阶梯。
test("浮层 z 序阶梯：整页框架 < 弹窗 < 右键菜单 < 图片预览、Toast", () => {
  const srcDir = join(import.meta.dirname, "..");
  /** 取该文件里**第一个** `z-[NN]`。注释里为解释阶梯写着一串 z-[NN]，必须先剥掉两种注释。 */
  const zOf = (rel: string) => {
    const src = readFileSync(join(srcDir, rel), "utf8")
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/^\s*\/\/.*$/gm, "");
    const m = /z-\[(\d+)\]/.exec(src);
    assert.ok(m, `${rel} 里找不到 z-[NN]（浮层必须显式声明层级）`);
    const n = Number(m[1]);
    assert.ok(n > 0 && n < 100, `${rel} 的 z 值 ${n} 不像层级值`);
    return n;
  };
  const frame = zOf("components/MobilePageFrame.vue");
  const modal = zOf("components/BaseModal.vue");
  const menu = zOf("components/ContextMenu.vue");
  const preview = zOf("components/message/ImageLightbox.vue");
  const toast = zOf("components/ToastHud.vue");

  assert.ok(
    frame < modal,
    `弹窗(z-${modal}) 必须高于整页框架(z-${frame})：否则移动端「设置/日志/收藏…」里打开的弹窗会被整页盖住（用户看到"点了没反应"）`,
  );
  assert.ok(modal < menu, `右键菜单(z-${menu}) 应高于弹窗(z-${modal})，否则菜单会被弹窗盖住`);
  assert.ok(
    modal < preview,
    `图片预览(z-${preview}) 应高于弹窗(z-${modal})：合并转发卡等弹窗里点图要看大图`,
  );
  assert.ok(
    modal < toast,
    `Toast(z-${toast}) 必须高于弹窗(z-${modal})：弹窗里的失败提示要看得见`,
  );
});

// ---------------- ⑬ 一级导航图标：统一图标库 + 唯一选中态出口 ----------------
//
// 用户 2026-10-22：「侧边栏那几个图标的选中状态我总觉得不满意，是不是自己画的？
// 全部替换成统一图标库里标准风格一致的。」
// ⇒ 自绘 path 退役；四枚图标统一来自 `lucide-vue-next`，选中态由 **一个家** 的
// `.nav-glyph-btn[data-active]` / `.nav-glyph-pill[data-active]` 表达（药丸底 + 主题色 + 弹簧）。
// 这条判据同时挡两种退化：① 某一枚又手绘回去；② 某个导航项忘了把 `active` 传下去。
test("一级导航图标：全部走 lucide 唯一出口，选中态由 data-active 驱动", () => {
  const srcDir = join(import.meta.dirname, "..");
  const nav = readFileSync(join(srcDir, "components", "NavRail.vue"), "utf8");
  const selectable = ["chats", "contacts", "favorites", "links"];
  for (const key of selectable) {
    assert.ok(
      nav.includes(`<NavIcon name="${key}" :active="navState === '${key}'" />`),
      `NavRail 的「${key}」没有把选中态传给 NavIcon：要写成 <NavIcon name="${key}" :active="navState === '${key}'" />`
    );
    assert.match(
      nav,
      new RegExp(`:data-active="navState === '${key}'"`),
      `NavRail 的「${key}」缺少 data-active：选中态的底色与缩放不会生效`,
    );
  }
  const navIcon = readFileSync(join(srcDir, "components", "ui", "NavIcon.vue"), "utf8");
  const navIcons = readFileSync(join(srcDir, "components", "ui", "navIcons.ts"), "utf8");
  // 造型表改成"登记 registry 键"：仍要求来自统一图标库，但入口已收窄到 `Icon.vue`
  // （navIcons 自己不再 import 组件）。
  assert.match(
    navIcons,
    /from "@\/components\/ui\/iconRegistry"/,
    "导航图标必须来自统一图标库（以 Icon.vue 的 registry 键登记）",
  );
  const registry = readFileSync(join(srcDir, "components", "ui", "iconRegistry.ts"), "utf8");
  const registryKeys = new Set(
    [...registry.matchAll(/^\s*"([a-z0-9-]+)":\s*[A-Za-z]/gm)].map((m) => m[1]),
  );
  assert.ok(registryKeys.size >= 50, `只解析出 ${registryKeys.size} 个 registry 键 ⇒ 键表形状变了`);
  for (const key of selectable) {
    const hit = navIcons.match(new RegExp(`\\b${key}:\\s*"([a-z0-9-]+)"`));
    assert.ok(hit, `图标表里少了「${key}」这一格`);
    assert.ok(registryKeys.has(hit[1]), `「${key}」登记了 registry 里没有的键 "${hit[1]}"`);
  }
  assert.match(navIcon, /from "@\/components\/ui\/navIcons"/, "NavIcon 必须消费唯一造型表");
  assert.match(
    navIcon,
    /:data-active="props\.active \? 'true' : 'false'"/,
    "NavIcon 没把 active 落成 data-active：外层选中态样式接了个空开关",
  );
  assert.ok(!/d="M/.test(navIcon), "NavIcon 不该再自绘 path：造型统一交给图标库");
  assert.match(navIcon, /from "@\/components\/ui\/Icon\.vue"/, "NavIcon 必须走 Icon.vue 这一唯一出口");
  const css = readFileSync(join(srcDir, "style.css"), "utf8");
  assert.match(css, /\.nav-glyph-btn\[data-active="true"\]/, "rail 选中态样式缺失");
  assert.match(css, /\.nav-glyph-pill\[data-active="true"\]/, "底栏选中态样式缺失");
  // 两端同一个家：移动端那一侧也必须渲染同一批 name，且两边都不许再自己画导航图形
  const layout = readFileSync(join(srcDir, "layouts", "ResponsiveLayout.vue"), "utf8");
  for (const key of selectable) {
    assert.ok(layout.includes(`<NavIcon name="${key}"`), `移动端这一侧的「${key}」没走同一个图标出口`);
  }
  assert.ok(!/<svg\b/.test(nav), "NavRail 不该再有内联 <svg>");
  assert.ok(!/<svg\b/.test(layout), "ResponsiveLayout 不该再有内联 <svg>");
  assert.ok(!/d="M/.test(nav) && !/d="M/.test(layout), "path 数据又出现抄本（同一造型会有两份）");
  // 反向：这四项之外不应再有别的 `navState === '<key>'` 图标高亮（否则清单就过期了）
  const keys = [...nav.matchAll(/navState === '([a-zA-Z]+)'/g)].map((m) => m[1]);
  const unknown = [...new Set(keys)].filter((k) => !selectable.includes(k));
  assert.deepEqual(
    unknown,
    [],
    `NavRail 里出现了清单外的可选中 key：${unknown.join(", ")} —— 请同步上面的 selectable 清单`,
  );
});

// ---------------- ⑭ 预览 objectURL 归缓存所有：消费者不得 revoke ----------------
//
// 真实缺陷（用户 2026-09-21）：「任务详情里的图片大概率加载失败」。
// 根因不在"读不到字节"，而在**生命周期**：`loadContentPreview` 把 objectURL 缓存在模块级
// Map 里，同一个 cid 的 URL 是**大家共用的同一个字符串**（一张待办描述图会同时存在于
// 聊天时间线的任务卡、看板表单、任务详情）。`TodoImageThumb` 当时在卸载/换图时
// `revokeObjectURL`，于是"关掉一次详情弹窗""虚拟列表回收一行"都会把所有其它视图的图
// 一起打回裂图；而缓存里那个 URL 已经死了却仍被命中 ⇒ 退避重试也救不回来（只能重启）。
// 判据：拿预览缓存 URL 的消费组件**一律不许出现 revokeObjectURL**（自己造 URL 的组件
// 如 MergeCardModal / ProfileSection 不在此列，它们的 URL 没进任何共享缓存）。
test("预览缓存 URL 的消费者不得 revokeObjectURL（会把同一张图的其它视图一起打裂）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const consumers = [
    ["components", "TodoImageThumb.vue"],
    ["components", "message", "MessageImageBubble.vue"],
    ["components", "message", "ImageLightbox.vue"],
    ["components", "FavoritePanel.vue"],
  ];
  for (const rel of consumers) {
    const file = join(srcDir, ...rel);
    const src = readFileSync(file, "utf8");
    // 只认**调用**（`URL.revokeObjectURL(...)`）：注释里提到这个名字是允许的（本文件的说明就是要留痕）
    assert.ok(
      !/URL\.revokeObjectURL\s*\(/.test(src),
      `${rel.join("/")} 里出现了 revokeObjectURL：预览 URL 归 filePreview/favoritePreview 的缓存所有，` +
        `消费者 revoke 会连带杀掉同一 cid/msg_id 在别处的图，且缓存会一直返回那个死 URL`,
    );
  }
});

// ---------------- ⑮ 滚动落定的轮询定时器必须在卸载时清掉 ----------------
//
// 真实缺陷（PR #24 审查发现）：`scrollToIndex` 会开一个 1.5s 落定窗口，里面用 `setInterval`
// 每 100ms 校正一次（`pollJump`）。窗口的**自动收口只发生在 `applyJump` 内部**，而它开头就是
// `if (!j || !el) return;` —— `el` 是容器 ref，组件卸载后 Vue 会把它置 null，于是
// "过窗就 clearInterval"那一支永远走不到 ⇒ 定时器以 10Hz 常驻在一个已经死掉的组件上。
// 只要"关掉带列表的辅助窗口 / 切会话"正好落在落定窗口里就漏一条，且不会自愈。
// 判据：`onBeforeUnmount` 里必须**显式**清 `jumpTimer`（将来把落定逻辑改成别的形态时，
// 只要还留着一个跨窗口的定时器，这条就得跟着改，不能默默失效）。
test("VirtualList：落定轮询定时器必须在 onBeforeUnmount 里清理", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "components", "VirtualList.vue"), "utf8");
  const start = src.indexOf("onBeforeUnmount(() => {");
  assert.notEqual(start, -1, "VirtualList 的卸载钩子不见了 ⇒ 这条判据失去锚点");
  const end = src.indexOf("\n});", start);
  assert.notEqual(end, -1, "VirtualList 的卸载钩子没有正常闭合");
  const cleanup = src.slice(start, end);
  assert.ok(
    cleanup.includes("clearInterval(jumpTimer)"),
    "onBeforeUnmount 没清 jumpTimer：组件在落定窗口内卸载后，100ms 轮询不会停" +
      "（applyJump 在 `!el` 处就返回了，走不到过窗自清那一支）",
  );
});

/**
 * 图片预览必须**只有一个渲染点**（用户 2026-09-24 #40：看图是一个公共能力）。
 *
 * 原先 `ImageLightbox` 被四处各挂一份（会话 / 任务看板 / 任务详情 / 合并转发卡片），
 * 每份自己持有 `images/index/open`。后果不是重复代码那么简单：
 * - 同一件"看图"在不同入口的能力取决于那个面板有没有把数组传全（会话里能整屏左右循环、
 *   任务里只有那一条的几张图，这本该是同一个契约）；
 * - 加一个入口就得再抄一遍，而"合并卡片的图是 objectURL、组件一关就被回收"这份知识
 *   锁在那个组件里 —— 预览搬到全局后正是靠**来源标记**才没把这条保证弄丢。
 *
 * 所以钉两件事：渲染点只有一个（在壳层），别的组件只能经 store 调用。
 */
test("图片预览只有一处渲染点，其余组件一律走 useImagePreviewStore", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(join(srcDir, "components")).concat(
    collectVueFiles(join(srcDir, "layouts")),
  );
  const renderers: string[] = [];
  const stateful: string[] = [];
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    // 只数**模板段里、去掉 HTML 注释之后**的元素。
    // 为什么不是"看行首是不是 `<!--`"：注释常常是多行的，提到 `<ImageLightbox>`
    // 的那一行本身不带 `<!--`（第一版就是这么写的，结果三处注释全被当成渲染点）。
    // 模板里的注释不可能嵌套 ⇒ `<!--[\s\S]*?-->` 这个非贪婪匹配就是精确的。
    const tplAt = src.indexOf("<template>");
    if (tplAt > 0) {
      const tpl = src.slice(tplAt).replace(/<!--[\s\S]*?-->/g, "");
      for (const _m of tpl.matchAll(/<ImageLightbox[\s/>]/g)) {
        // 只报文件不报行号：注释被剥掉之后偏移就变了，报出来的行号会是**错的**，
        // 宁可少给一个信息也不要给假的（要定位在文件里搜 `<ImageLightbox` 即可）。
        renderers.push(rel);
      }
    }
    // 别人不许再自己攒一套 open/index 状态（那等于又长出第二个预览实例）
    if (
      rel !== "layouts/ResponsiveLayout.vue" &&
      rel !== "components/GroupTodosWindow.vue" &&
      /const\s+\w*lightbox\w*\s*=\s*ref\(/i.test(src)
    ) {
      stateful.push(rel);
    }
  }
  // 允许**三个文档各一个实例**：主窗口的覆盖层（主界面 + 移动端）、群任务窗口
  // （任务看板里也会点开图片）、独立预览窗口（2026-11-06 恢复，桌面端全局单例）。
  // "全局只有一个预览"说的是**同一时刻用户看到的界面**：每个 WebView 文档各有自己的
  // Pinia 实例，但桌面端主窗口/任务窗口那份覆盖层在 `inWindow` 时让位，
  // 实际画图的只有独立窗口那一份。
  assert.deepEqual(
    [...new Set(renderers)].sort(),
    [
      "components/GroupTodosWindow.vue",
      "components/window/PreviewWindow.vue",
      "layouts/ResponsiveLayout.vue",
    ],
    `图片预览的渲染点不对：${renderers.join(", ")} —— 只许壳层覆盖层 + 群任务窗口 + 独立预览窗口三处`,
  );
  assert.deepEqual(stateful, [], `这些组件还自己持有预览开关状态：${stateful.join(", ")}`);
  // store 侧：唯一那份实例绑在 store 上，不是本地 ref
  const shell = readFileSync(join(srcDir, "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(shell, /const preview = useImagePreviewStore\(\)/, "壳层要挂 store");
  assert.match(shell, /:images="preview\.images"/, "渲染点的数据来自 store");
  // 左右切换写的也是 store 的 index（写成组件本地 ref 就等于把"当前看第几张"又搬回局部）
  assert.match(shell, /v-model:index="preview\.index"/, "切换下标也写回 store");
});

/**
 * 布局级断点必须叠加 `desktop:`（#27）。
 *
 * 安卓启动时系统权限弹框盖住 WebView 首次布局，那一刻视口宽度会读到兜底档（980px），
 * 于是 JS 判"移动"而 CSS 判"桌面"：导航栏回来、底部安全区内边距被清零、抽屉按 980 铺满。
 * 所以**决定结构**的那几个断点必须同时要求"本机不是移动布局"，而 `is-mobile` 这个类
 * 只有 `useAppStore.applyIsMobile()` 一个写者（判据 = platform.ts 的 resolveMobileLayout）。
 *
 * 表里每条都是"少了它手机就当桌面用"的那一类；纯文字密度（`sm:inline` 的秒级时间戳等）
 * 刻意不在这里 —— 那些在宽视口下多显示一点无害，钉进去只会让人下次不敢用断点。
 */
test("布局级断点必须叠加 desktop: 变体（移动端视口会说谎）", () => {
  const cases: [string, string][] = [
    ["../components/NavRail.vue", "md:flex"],
    ["../layouts/ResponsiveLayout.vue", "md:block"],
    ["../layouts/ResponsiveLayout.vue", "md:pb-0"],
    ["../layouts/ResponsiveLayout.vue", "md:flex"],
    ["../components/FavoritePanel.vue", "sm:flex-col"],
    ["../components/FavoritePanel.vue", "sm:flex-none"],
    ["../components/search/ChatSearchDialog.vue", "md:flex-row"],
    ["../components/DevDiagPanel.vue", "sm:grid-cols-2"],
  ];
  const bare: string[] = [];
  for (const [rel, util] of cases) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8");
    for (const line of src.split("\n")) {
      if (!line.includes(util)) continue;
      // 只查 class 里的那次出现：注释里提一句不算违反
      const cls = /class="[^"]*"/.exec(line);
      if (!cls) continue;
      const idx = cls[0].indexOf(util);
      if (idx < 0) continue;
      const before = cls[0].slice(Math.max(0, idx - 9), idx);
      if (!before.endsWith("desktop:")) bare.push(`${rel}  ${util}`);
    }
  }
  assert.deepEqual(
    bare,
    [],
    `这些结构级断点没叠 desktop:，移动布局下也会被视口宽度点亮：${bare.join(" · ")}`,
  );
});

test("`desktop:` 变体必须在 tailwind 里注册（拼错的后缀会静默不生效）", () => {
  const cfg = readFileSync(new URL("../../tailwind.config.js", import.meta.url), "utf8");
  assert.ok(cfg.includes('addVariant("desktop"'), "tailwind.config.js 里没有 desktop 变体");
  assert.ok(
    cfg.includes("html:not(.is-mobile)"),
    "变体的选择器必须是 html:not(.is-mobile) —— 与 useAppStore 写的那个类同名才对得上",
  );
});

test("字母头像那三个标识符：写回来就必须报（夹具）", () => {
  for (const src of [
    `<script setup>import { avatarInitial } from "@/utils/color";</script>`,
    `<script setup>const c = nameToColor(n);</script>`,
    `<template><span class="gosslan-avatar-initial">KEEN</span></template>`,
  ]) {
    assert.ok(findRetiredLetterAvatarUsage(src).length >= 1, `这条复活没被抓到：${src}`);
  }
  assert.deepEqual(
    findRetiredLetterAvatarUsage(`<template><span class="gosslan-avatar-emoji" aria-hidden="true">{{ seed?.emoji }}</span></template>`),
    [], "emoji 头像那条不该被误报");
});

test("src 下没有任何一处还在走字母头像", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findRetiredLetterAvatarUsage(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `字母头像复活了：\n${bad.join("\n")}`);
});

test("模板里挂上的 BEM 修饰类必须在 CSS 里有定义（夹具）", () => {
  const used = `<template><div class="mention-token" :class="{ 'mention-token--self': isMe }">x</div></template>`;
  // ① 用了却没定义 ⇒ 报（这类缺陷的形态是"界面静默退化"，没有任何测试会红）
  assert.equal(findModifierClassWithoutStyle(used, "").length, 1, "缺定义的修饰类必须报出来");
  // ② 同文件 <style> 里定义了 ⇒ 放行
  const withOwnStyle = used + `<style>.mention-token--self { font-weight: 600; }</style>`;
  assert.deepEqual(findModifierClassWithoutStyle(withOwnStyle, ".x{}"), []);
  // ③ 定义在全局 style.css 里也算
  assert.deepEqual(
    findModifierClassWithoutStyle(used, ".mention-token--self{color:red}"), [],
    "定义在全局样式里也算数");
  // ④ 多行 :class 对象写法同样要判得住（真实代码里就是这种）
  const multiline = `<template><div :class="{
      'a-mod--on': x,
    }">y</div></template>`;
  assert.equal(findModifierClassWithoutStyle(multiline, "").length, 1, "多行对象写法不能漏");
  // ⑤ 只扫 class 属性：注释里写一句 `foo--bar` 不算使用（否则护栏会因为注释而红）
  assert.deepEqual(
    findModifierClassWithoutStyle(`<template><!-- foo--bar --><div class="ok">z</div></template>`, ""), []);
  // ⑥ 三元字符串写法 —— 仓里真实存在（ChatSearchDialog 的筛选 chip），漏了它这枚类就没人守
  assert.equal(
    findModifierClassWithoutStyle(
      `<template><div :class="on ? 'a-chip--on' : ''">y</div></template>`, "").length, 1,
    "三元字符串写法不能漏");
  // ⑦ 数组写法（多行，仓里有 14 处 :class="[")
  assert.equal(
    findModifierClassWithoutStyle(
      `<template><div :class="[\n  'base',\n  'a-chip--on',\n]">y</div></template>`, "").length, 1,
    "数组写法不能漏");
  // ⑧ 反向：CSS 变量工具类里也含 `--`，不许被认成修饰类（否则全库几百处误报）
  assert.deepEqual(
    findModifierClassWithoutStyle(
      `<template><div class="bg-[var(--gosslan-bg)] text-[color-mix(in_srgb,var(--gosslan-warning)_8%,transparent)] hover:bg-[var(--x)]">y</div></template>`,
      ""),
    [],
    "Tailwind 的 CSS 变量工具类不是修饰类");
});

test("全库扫到的修饰类清单要非空转（同一个解析器，不靠第二条正则）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const names = new Set<string>();
  for (const f of collectVueFiles(srcDir)) {
    for (const n of modifierClassesUsed(readFileSync(f, "utf8"))) names.add(n);
  }
  // 下限取自今天仓里的三枚（@你加重 / 筛选 chip 选中 / 菜单危险项）。
  // 只许"变少即红"：解析器哪天退化到什么都认不出，这条会红而不是安静地绿着。
  assert.ok(
    names.size >= 3,
    `只认出 ${names.size} 枚修饰类（${[...names].join(", ")}）⇒ 扫描口径疑似失效，这条判据在空转`);
});

test("src 下每个修饰类都能在样式里找到定义", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const globalCss = readFileSync(join(srcDir, "style.css"), "utf8");
  const bad: string[] = [];
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    for (const issue of findModifierClassWithoutStyle(src, globalCss)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  // "解析器今天到底认出了几枚"由上一条用例防空转（同一条口径，不留第二把尺子）
  assert.deepEqual(bad, [], `这些修饰类挂上去了却没有样式定义：\n${bad.join("\n")}`);
});

/**
 * 整屏图片覆盖层只许长在**统一渲染点**（§12：收藏里的图必须走统一图片预览）。
 *
 * 为什么上一那条判据不够：它数的是 `<ImageLightbox>` 标签与名字里带 `lightbox` 的本地 ref。
 * 而"自己长一个查看层"这件事的**形状**根本不是这两条 —— 用户报的收藏页拿的是一个叫
 * `viewer` 的本地 ref + 一句 `fixed inset-0` 的整屏按钮里包 `<img :src="viewer">`，
 * 于是判据在、它抓不到 ⇒ 那是**半空转的判据**，比没有判据更坏（会让人以为这一格有人守着）。
 *
 * 这条按形状抓：模板里（剥掉 HTML 注释之后）凡是一个带 `fixed` 且带 `inset-0` 的元素**内部**
 * 出现 `<img :src="X">`，而 X 是本组件 script 段里 `const X = ref(...)` 声明的 —— 就是第二个预览实例。
 * 白名单只有那两个渲染点（壳层覆盖层 + 群任务窗口）；缩略图不算（它不在整屏元素内部，
 * 且绑的是数组/prop 而不是本地图像状态）。
 *
 * 反向自证（非空转）：把 FavoritePanel 接进统一预览之后这一条应当绿；
 * 谁再写一个私有查看层 ⇒ 这一条点名报红，而上一那条不会。
 */
test("整屏图片覆盖层只许长在统一渲染点（私有 viewer 是第二个预览实例）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(join(srcDir, "components")).concat(collectVueFiles(join(srcDir, "layouts")));
  const ALLOWED = new Set(["layouts/ResponsiveLayout.vue", "components/GroupTodosWindow.vue"]);
  const offenders: string[] = [];
  for (const f of files) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (ALLOWED.has(rel)) continue;
    const full = readFileSync(f, "utf8");
    const tplAt = full.indexOf("<template>");
    if (tplAt < 0) continue;
    const script = full.slice(0, tplAt);
    const tpl = full.slice(tplAt).replace(/<!--[\s\S]*?-->/g, "");
    const localRefs = new Set<string>();
    for (const m of script.matchAll(/const\s+([A-Za-z_$][\w$]*)\s*=\s*ref[<(]/g)) localRefs.add(m[1]);
    if (!localRefs.size) continue;
    // 逐个找"整屏元素"：class 里同时出现 fixed 与 inset-0 的开标签，往后取到它内部 900 字符
    for (const m of tpl.matchAll(/<([a-zA-Z]+)[^>]*class="[^"]*\bfixed\b[^"]*\binset-0\b[^"]*"[^>]*>/g)) {
      const inner = tpl.slice(m.index, m.index + 900);
      const img = /<img\b[^>]*:src="([A-Za-z_$][\w$]*)"/.exec(inner);
      if (img && localRefs.has(img[1])) offenders.push(`${rel}（整屏元素里直出本地 ref ${img[1]}）`);
    }
  }
  assert.deepEqual(
    [...new Set(offenders)],
    [],
    "这些组件自己长了一层整屏图片查看器 ⇒ 必须改走 useImagePreviewStore.openGallery()（统一渲染点只有壳层覆盖层与预览窗口）",
  );
});

test("笔记图片预览复用全局预览：不得自建 NoteImage / BaseModal 查看层", () => {
  const srcDir = join(import.meta.dirname, "..");
  for (const rel of ["components/FavoritePanel.vue", "components/NoteEditor.vue"]) {
    const src = readFileSync(join(srcDir, rel), "utf8");
    assert.ok(!/\bNoteImage\b/.test(src), `${rel} 不得再引用自建图片查看组件 NoteImage`);
    assert.ok(/preview\.openGallery\(/.test(src), `${rel} 的笔记图片必须走 useImagePreviewStore.openGallery()`);
    assert.ok(!/\bdata-note-expanded\b/.test(src), `${rel} 不得保留自建放大层`);
  }
  assert.equal(
    existsSync(join(srcDir, "components", "NoteImage.vue")),
    false,
    "NoteImage.vue 是重复的预览组件，不能重新加回；缩放/翻页/保存/手势都由全局 ImageLightbox 负责",
  );
  const custom: string[] = [];
  for (const f of collectVueFiles(join(srcDir, "components"))) {
    if (/data-note-expanded/.test(readFileSync(f, "utf8"))) {
      custom.push(f.slice(srcDir.length + 1).replaceAll("\\", "/"));
    }
  }
  assert.deepEqual(custom, [], `这些组件还在自建笔记图片放大层：${custom.join(", ")}`);
});

/**
 * 每一个 `<TodoImageThumb>` 调用点都必须**同时**带 `clickable` 与 `@open=`（§12「要做就做完整」）。
 *
 * 为什么钉这一条而不是钉"文件名单"：`TodoImageThumb` 的 `clickable` 默认值是 **false**
 * （`withDefaults(..., { clickable: false })`），于是"漏给一个 prop"这件事的形状是
 * **代码看起来完全正常、图就是点不动** —— 编译过、类型过、单测过，只有真人去点才发现。
 * 本仓真发生过两次：先是收藏（卡片图 + 详情 `<img>` 两处都没入口，已修 `a077850`），
 * 修完那一轮**同一个开关在聊天时间线的任务卡上仍然漏着**（复审 §12 那一行当时写的原话
 * 就包含「卡片图 clickable 默认 false」，说明这一类是被知道的，只是没被数完调用点）。
 *
 * 判据的输入由代码自己声明：扫组件目录数 `<TodoImageThumb` 的出现点，不手抄文件名单 ⇒
 * 新增一个调用点而忘了给 `clickable`，这条当场点名。
 */
test("每个任务图片缩略图调用点都必须可点（clickable 默认 false 会静默吞掉预览入口）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(join(srcDir, "components")).concat(
    collectVueFiles(join(srcDir, "layouts")),
  );
  const offenders: string[] = [];
  let sites = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    const tplAt = src.indexOf("<template>");
    if (tplAt < 0) continue;
    // 剥注释的理由与上面那条一样：写在注释里的标签不是调用点（`[^>]*` 这个字符类匹配换行，
    // 所以多行属性写法的标签也能整段取到）。
    const tpl = src.slice(tplAt).replace(/<!--[\s\S]*?-->/g, "");
    for (const m of tpl.matchAll(/<TodoImageThumb\b[^>]*>/g)) {
      sites += 1;
      const tag = m[0];
      if (!/\bclickable\b/.test(tag) || !/@open=/.test(tag)) {
        offenders.push(f.slice(srcDir.length + 1).replaceAll("\\", "/"));
      }
    }
  }
  // 空转前置：一个调用点都没数到 ⇒ 组件改名/被搬走，这条判据就变成恒过
  assert.ok(sites > 0, "一个 <TodoImageThumb> 调用点都没数到 —— 组件改名的话这条判据已经空转");
  assert.deepEqual(
    [...new Set(offenders)].sort(),
    [],
    `这些调用点漏了 clickable 或 @open ⇒ 缩略图渲染出来但点不动（默认值 clickable:false）：${offenders.join(", ")}`,
  );
});

/**
 * 任务描述里的 @ 必须走**同一份**渲染件（第二阶段 §9「统一的 @ 渲染覆盖聊天和任务」）。
 *
 * 语义早就单源在 `utils/linkify`（`mention` / `mention-self` 两个 kind，由调用方传 `self` 决定
 * 显示成什么），缺的是**覆盖面**：聊天气泡与长文弹窗都渲染 @，而任务卡与任务详情里
 * `{{ todo.description }}` / `{{ item.description }}` 是裸插值 ⇒ 描述里 @ 到我时既不高亮、
 * 也不显示「@你」，与同一条消息在聊天里的表现不一致。
 *
 * 判据的输入由代码自己声明（§6① 的教训：同一个判断在两处各写一次迟早分叉）：
 * "属于任务这一族"= 该文件引用 `TodoItem` 或 `parseTodo`，**不是**我手抄的文件名单；
 * "在渲染描述"= 模板里（剥掉 HTML 注释之后）出现 `{{ X.description }}` 这种裸插值。
 * 看板上那两处是**输入框**（`v-model="draft.description"`），本来就该是纯文本 ⇒ 不算渲染点。
 */
test("任务描述必须经统一渲染件出 @，不许再裸插值", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(join(srcDir, "components"));
  const offenders: string[] = [];
  let sites = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    // 归属由代码声明：引用任务这一族的类型/解析函数，才算"任务描述"的宿主
    if (!/TodoItem|parseTodo/.test(src)) continue;
    const tplAt = src.indexOf("<template>");
    if (tplAt < 0) continue;
    const tpl = src.slice(tplAt).replace(/<!--[\s\S]*?-->/g, "");
    // 分母数的是"这一族里渲染描述的点"，**两种写法都算**（裸插值与 `:text="x.description"`）：
    // 只数违规那种的话，全部迁完之后 sites=0，这条判据就分不清"迁完了"与"整族被摘掉了"。
    const renders = tpl.match(/[\w$]+(?:\.[\w$]+)*\.description\b/g) ?? [];
    const localRenders = tpl.match(/\{\{\s*description\s*\}\}/g) ?? [];
    sites += renders.length + localRenders.length;
    for (const m of tpl.matchAll(/\{\{\s*[\w$]+(?:\.[\w$]+)*\.description\s*\}\}/g)) {
      offenders.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}（${m[0]}）`);
    }
    // 卡片先取实时表（`live`）再渲染本地 `description` 也是一种正常形状；
    // 但若退回裸插值，同样会丢掉 @ 高亮 ⇒ 两种写法都要点名。
    for (const m of tpl.matchAll(/\{\{\s*description\s*\}\}/g)) {
      offenders.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}（${m[0]}）`);
    }
  }
  // 空转前置：一个渲染点都没数到 ⇒ 任务描述被整族摘掉或改名了，这条判据就恒过
  assert.ok(sites > 0, "一个「任务描述」渲染点都没数到 —— 改名/搬走的话这条判据已经空转");
  assert.deepEqual(
    offenders,
    [],
    `这些任务描述是裸插值 ⇒ 描述里的 @ 不高亮、@到我也不显示「@你」，与聊天里的同一句话不一致：` +
      offenders.join("、") + " —— 改法是换 <MentionText :text=... />（语义仍走 utils/linkify）",
  );
});

/**
 * 「@你」「[任务@你]」这类**查看者视角的文案**不许写进生产码（第二阶段 §8 与 §9 的交叉锁）。
 *
 * 为什么钉字面量而不是钉调用：这一类缺陷有两种相反的发生方向 —— ① 渲染端图省事直接把
 * `@你` 写死（换语言/换视角就错）；② 更坏的一种是**在发送或落库侧替换文案**，那等于把
 * "我自己的视角"烧进公共数据，对端与历史都会跟着错。方向②由群聊轮的跨进程判据钉
 * （库里那串字节必须逐字等于原文），这条钉方向①：文案的唯一来源是 `src/i18n/locales.ts`，
 * 生产码只能通过 `t("mention.self")` / `t("todo.mentionYou")` 取。
 *
 * 剥注释是因为这些字面量在注释里大量出现在（说明机制），**注释不是文案来源**；测试文件豁免
 * （`linkify.test.ts` 拿它当断言输入，那是判据不是产品文案）。
 */
test("查看者视角的 @ 文案只许存在于 i18n 名单里，生产码不许写死", () => {
  const srcDir = join(import.meta.dirname, "..");
  const walk = (dir: string, out: string[] = []): string[] => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full, out);
      else if (/\.(vue|ts)$/.test(e.name)) out.push(full);
    }
    return out;
  };
  const LITERALS = ["@你", "[任务@你]"];
  /**
   * 字典本体名单（豁免的**全集**，不是一个前缀规则）。
   *
   * 2026-10-07 字典按语言拆成两册后，这里从「一个字面路径」改成「点名三本」：
   * 用 `startsWith("i18n/locales")` 也能过，但那样任何落在该目录下的新文件都会**静默豁免**，
   * 而这条判据要的恰恰是「只有字典本体能带这些字面量」。新增一门语言的字典册要显式登记，
   * 忘了登记会当场红 —— 那是想要的形状，不是需要绕过的障碍。
   */
  const DICT_FILES = new Set(["i18n/locales.ts", "i18n/locales/zh-cn.ts", "i18n/locales/en-us.ts"]);
  const offenders: string[] = [];
  let scanned = 0;
  for (const f of walk(srcDir)) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (DICT_FILES.has(rel) || rel.endsWith(".test.ts")) continue;
    scanned += 1;
    const code = readFileSync(f, "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/^[ \t]*\/\/.*$/gm, "");
    for (const lit of LITERALS) if (code.includes(lit)) offenders.push(`${rel}（含 ${lit}）`);
  }
  // 前置：真的扫到了东西，否则"零违规"只是因为路径写错
  assert.ok(scanned > 50, `只扫到 ${scanned} 个文件 —— 目录口径不对，这条判据在空转`);
  assert.deepEqual(offenders, [], `这些生产码把查看者视角的文案写死了：${offenders.join("、")}`);
});


/**
 * 「与我相关未完成任务数」这枚蓝色徽标只许一处算、两处消费同一份（第二阶段 §23）。
 *
 * 现状是好的（本轮现算核实）：规则在 `utils/todos::openTodosForMe`，生产码唯一调用点是
 * `useChatStore.ts` 里产 `openTodoByConv` 的那一处，组件里 `openTodosForMe(` 命中 **0**；
 * 会话列表项与聊天头任务图标都读 `chat.openTodoByConv[...]`。但"只有一处"今天靠人自觉 ——
 * 而"同一个数在两处各算一次"正是本仓出过的事故形状（#23 那次是弹窗标题 (9) 进去看到 6 条；
 * 未读数也漂过一轮）。所以这里钉两条：
 *  ① 组件/布局里不得出现 `openTodosForMe(`（徽标的尺子只许 store 拿）；
 *  ② 那两个消费点必须真的在消费那份 map（防止有人把徽标改回本地现算，①就形同虚设）。
 *
 * ⚠️ 这里刻意**不**禁 `foldTodos(` 本身 —— 那是公共折叠尺子，谁都该用它。禁的是**喂给它的那份数据**：
 * 看板 / 任务面板 / 成员面板原先折 `chat.messages[convId]`（有上界的消息缓存），而徽标走后端全表读
 * ⇒ 同一句判据两个家。这条 judgement 在 2026-09-28 被现读推翻（`PAGE_SIZE × MAX_PAGES = 1000 条/会话`、
 * `MAX_CACHED_CONVS = 8` 个会话整块逐出）⇒ 由那条新判据 ⑳ 钉住，本条只管"数不许自己算"。
 */
test("「与我相关」徽标只许 store 算一次，两处 UI 必须消费同一份 map", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(join(srcDir, "components")).concat(collectVueFiles(join(srcDir, "layouts")));
  const recomputeRe = /\bopenTodosForMe\s*\(/g;
  const offenders: string[] = [];
  for (const f of files) {
    const code = readFileSync(f, "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
    if (recomputeRe.test(code)) offenders.push(f.slice(srcDir.length + 1).replaceAll("\\", "/"));
    recomputeRe.lastIndex = 0;
  }
  assert.deepEqual(
    offenders,
    [],
    "组件层自己算了一遍「与我相关任务数」⇒ 出现第二个真源。改法：读 store 的 `openTodoByConv`（判定见 utils/todos::openTodosForMe）",
  );
  // ② 两个消费点确实在消费那份 map（同源这件事本身也要有判据，不然下轮改回本地现算没人知道）
  for (const [rel, needle] of [
    ["components/ChatWindow.vue", "chat.openTodoByConv["],
    ["components/conversation/ConversationListItem.vue", "chat.openTodoByConv["],
  ] as [string, string][]) {
    const code = readFileSync(join(srcDir, rel), "utf8");
    assert.ok(code.includes(needle), `${rel} 的徽标数字不再来自 chat.openTodoByConv ⇒ 与"单一事实源"冲突`);
  }
  // 非空转：同一台解析器必须抓得到那个坏形状，且不误抓"只是注释里提一句"
  assert.ok(recomputeRe.test(`const n = openTodosForMe(foldTodos(list), me).length;`), "夹具没被抓到 ⇒ 这条判据是空转的");
  recomputeRe.lastIndex = 0;
  assert.ok(!recomputeRe.test(`// 判定见 utils/todos::openTodosForMe\nconst n = chat.openTodoByConv[id] ?? 0;`), "注释里的名字被误抓");
});


// ---------------- ⑳ 群任务的取数口只有一份（#154-9） ----------------
//
// 徽标走 `api.getGroupTodoMessages`（后端全表），而看板 / 任务面板 / 成员面板折的是
// `chat.messages[convId]` —— 那份消息缓存有**两道**上界（现读 `useChatStore.ts`：
// `PAGE_SIZE × MAX_PAGES = 1000 条/会话`、`MAX_CACHED_CONVS = 8` 个会话整块逐出）。
// 于是「徽标还亮着，看板里再也列不出这条任务」是可达状态：用户没法归档一个看不见的任务，
// 而创建记录被逐出、更新记录还留着时还会折出一个没有创建时间的任务。
// store 自己在 `refreshConversations` 的注释里就写着「用内存里已有的消息算不行」——
// 那句话当时只应用在徽标那一半。现在三处消费者都读 `chat.groupTodoRows`（与徽标同一次读）。
//
// ⚠️ `ChatWindow.vue` 里那处 `foldTodos(chat.messages[...])` 是**合法的**，不许一起禁掉：
// 它折的是「这一屏时间线上已经渲染出来的卡片」的状态索引，语义本来就是"屏上的这些"，
// 不是"这个群的全部任务"。⇒ 分母要含合规写法，否则这条判据改完那一刻就空转。
test("自动归档天数：前端与后端是同一个数（归档在前端算，判权在后端）", () => {
  // 为什么要有这一格：自动归档是**前端**计算的（不落库），而"已归档任务全体成员可删"的
  // 判权在 Rust。两个数一旦分叉，界面会给出一颗点了被拒的删除按钮（或反过来没有按钮）。
  const srcDir = join(import.meta.dirname, "..");
  const rust = readFileSync(join(srcDir, "..", "src-tauri", "src", "protocol.rs"), "utf8");
  const m = rust.match(/TODO_AUTO_ARCHIVE_DAYS:\s*i64\s*=\s*(\d+)/);
  assert.ok(m, "protocol.rs 里找不到 TODO_AUTO_ARCHIVE_DAYS ⇒ 判据自己失去了对象");
  assert.equal(Number(m[1]), TODO_AUTO_ARCHIVE_DAYS, "前后端自动归档天数必须同值");
});

test("群任务三处界面的取数口只许是那份全表读，不许再折有上界的消息缓存", () => {
  const srcDir = join(import.meta.dirname, "..");
  const readers = [
    "components/GroupTasksBoard.vue",
    "components/GroupTasksPanel.vue",
    "components/GroupMemberPanel.vue",
  ];
  for (const rel of readers) {
    const code = readFileSync(join(srcDir, rel), "utf8");
    assert.ok(
      code.includes("chat.groupTodoRows["),
      `${rel} 不再读那份全表任务行 ⇒ 与「徽标同源」冲突（#154-9）`,
    );
    // 判的是**喂给公共折叠尺子的那份数据**，不是写法：把行先 hoisting 成局部变量也算合规，
    // 但整份文件都不许再碰那两道有上界的消息缓存。
    assert.ok(
      !code.includes("chat.messages["),
      `${rel} 又折回那份有上界的消息缓存 ⇒ 任务会从看板消失而徽标常亮（#154-9）`,
    );
    assert.ok(
      code.includes("chat.ensureGroupTodoRows("),
      `${rel} 必须按需补读（冷启动只开任务窗时那份源还没读过），否则界面会空`,
    );
  }
  // 2026-10-27 起时间线卡片也并进同一条规矩：卡片与看板必须是**同一份源**。
  // 上一版这里写的是"时间线折消息缓存是对的"——那条豁免的代价是：长会话里更新行被消息缓存
  // 挤掉之后，卡片停在旧值/已删除任务仍像活着，而看板早就是新值（用户 2026-10-27 实测
  // 「聊天里看到、列表上没有」）。现在改成"全表读优先，从没读过时才退回缓存"。
  const timeline = readFileSync(join(srcDir, "components/ChatWindow.vue"), "utf8");
  const prefersFullRead = (code: string) =>
    /const todoLiveRows = computed\(\(\) => \{[\s\S]{0,900}chat\.groupTodoRows\[convId\][\s\S]{0,300}chat\.messages\[convId\]/.test(code);
  assert.ok(prefersFullRead(timeline), "时间线卡片必须优先折那份全表源（与看板同源）");
  assert.ok(
    timeline.includes("todoTombstoneIds(") && timeline.includes(":todo-deleted-ids="),
    "墓碑也要传进卡片：否则已删除任务在聊天里仍是一张活卡",
  );
  // 非空转：坏形状（只读消息缓存）必须被同一台解析器抓到
  const bad = `const todoLiveRows = computed(() => { const convId = chat.activeConv; return chat.messages[convId] ?? []; });`;
  assert.ok(!prefersFullRead(bad), "解析器抓不到坏形状 ⇒ 这条判据是空转的");
});

// ---------------- ⑲ 「有人@我」只许走那一个三态入口（第二阶段 §10／#103） ----------------
//
// 修掉的缺陷：文本消息「有没有 @ 到我」原先只按**昵称**判。昵称可变（改过名字之后，历史上
// 那些 @ 就不再指向这个人）又不唯一（群里两个人可以同名 ⇒ 一个人被 @，两个人一起亮红点），
// 所以它天生带错。现在链路里带了「@ 了谁」的设备 id 名单，判定改走 `messageMentionsMe`。
//
// 这条判据防的是**回归的路径**：昵称那条没删（旧版本对端不认识这个字段，删了它们就永远
// 判不出 @ ⇒ 比原缺陷更糟），但它只许作为兜底待在 `messages.ts` 内部。任何调用点直接
// `messageMentionsName(rec, myName)` 都等于把这条 bug 原地复活，而界面上一切照常 ——
// 只有改名和同名这两种场景会静默判错，正是最难发现的那类。
test("「有人@我」只许走 messageMentionsMe：昵称判定不许在调用点直接出现", () => {
  const srcDir = join(import.meta.dirname, "..");
  const walk = (dir: string, out: string[] = []): string[] => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full, out);
      else if (/\.(ts|vue)$/.test(e.name)) out.push(full);
    }
    return out;
  };
  const BYPASS = ["messageMentionsName(", "messageMentionsAll("];
  const offenders: string[] = [];
  let scanned = 0;
  for (const f of walk(srcDir)) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    // messages.ts 是三态那条兜底的**唯一**合法落点；测试里按名字判是夹具的一部分
    if (rel === "utils/messages.ts" || rel.endsWith(".test.ts")) continue;
    scanned += 1;
    const code = readFileSync(f, "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/^[ \t]*\/\/.*$/gm, "");
    for (const lit of BYPASS) if (code.includes(lit)) offenders.push(`${rel}（含 ${lit}）`);
  }
  // 前置：真的扫到了东西，否则"零违规"只是因为路径写错
  assert.ok(scanned > 50, `只扫到 ${scanned} 个文件 —— 目录口径不对，这条判据在空转`);
  assert.deepEqual(
    offenders,
    [],
    "绕过三态入口直接按昵称判 @ ⇒ 改名与同名两种场景会静默判错。改法：调 `messageMentionsMe(rec, {id, name})`",
  );
  const messagesSrc = readFileSync(join(srcDir, "utils", "messages.ts"), "utf8");
  // ① 唯一入口必须真的还在被消费者用着 —— 否则上面的"零违规"只是因为没人判 @ 了
  const storeSrc = readChatStoreSrc(join(srcDir, "stores", "useChatStore.ts"));
  // 2026-09-28：这三条规则整体搬进 `messages.ts::freshMentionedConvs`（搬的目的就是能吃单测）。
  // ⇒ 消费者侧现在认的是**那个入口的调用**，同时**入口自己**必须还在调 `messageMentionsMe`：
  //   两头都钉，才同时排掉「搬成一个没人调的空壳」与「store 里再各判一遍」这两种复活。
  assert.ok(
    /\bfreshMentionedConvs\s*\(/.test(storeSrc),
    "useChatStore 不再判「有人@我」⇒ 红点整条消失，而上面那条零违规是假的",
  );
  assert.ok(
    /function freshMentionedConvs[\s\S]*?messageMentionsMe\s*\(/.test(messagesSrc),
    "freshMentionedConvs 里没在调 messageMentionsMe ⇒ 三态入口成了没人走的死代码，红点改由别处判 = 第二个入口",
  );
  // ② 三态的 id 那条分支必须还在（不许把 messageMentionsMe 压回"只看昵称"）
  assert.ok(
    /Array\.isArray\(\s*ids\s*\)/.test(messagesSrc) && messagesSrc.includes("ids.includes(me.id)"),
    "messageMentionsMe 里的 id 分支不见了 ⇒ 三态被压回两态，本次修的缺陷原样复活",
  );
  // ③ 兜底那条也必须还在：旧版本对端不带这个字段，删掉它 = 那些消息永远不亮
  assert.ok(
    /textMentionsName\(\s*rec\.content/.test(messagesSrc),
    "昵称兜底被删 ⇒ 不认识 mentions 字段的旧对端发的 @ 再也判不出来（INV-P24 降级）",
  );
  // ④ 「用户此刻在不在看」这条口径只许有一个家，而且红点那条必须真的把它传进去：
  //   "会话开着"不等于"看着"（桌面端启动会自动打开最近那个会话），只按开着就抑制红点，
  //   同一个瞬间会出现「已读说没在看、红点说在看」两种相反答案 —— 两处各写一遍迟早只改一处。
  assert.ok(
    /activeVisible:\s*chatViewerLooking\(\)/.test(storeSrc),
    "红点那条没把「在不在看」传进 freshMentionedConvs ⇒ 退回「开着就等于看着」，后台窗口里收到的 @ 会被静默咽掉",
  );
  const hiddenHits = storeSrc.split("!document.hidden && app.chatVisible").length - 1;
  assert.equal(
    hiddenHits,
    1,
    `「!document.hidden && app.chatVisible」这个组合在 store 里出现 ${hiddenHits} 次（应为 1 次，只在 chatViewerLooking 那一处）⇒ 这条口径又分出第二个家，两条规则迟早只改一处`,
  );
  const lookerUses = storeSrc.split("chatViewerLooking()").length - 1;
  assert.ok(
    lookerUses >= 2,
    `chatViewerLooking() 只被引用 ${lookerUses} 次 ⇒ 已读与红点两条没有真的共用这份口径（定义那一处不计）`,
  );
  // 非空转：同一台解析器要抓得到那个坏形状，且不误抓"只是注释里提一句"
  const bad = `const hit = myName ? messageMentionsName(rec, myName) : false;`;
  assert.ok(BYPASS.some((lit) => bad.includes(lit)), "夹具没被抓到 ⇒ 这条判据是空转的");
  const commentOnly = `// 兜底走 messageMentionsName(rec, myName)\nconst ok = chat.mentionedConvs.has(id);`;
  const stripped = commentOnly.replace(/^[ \t]*\/\/.*$/gm, "");
  assert.ok(!BYPASS.some((lit) => stripped.includes(lit)), "注释里的名字被误抓");
});

// ---------------- ⑳ 「@ 了谁」这条链的七段，断在哪一段就报哪一段 ----------------
//
// 为什么需要它：这条链**跨了两种语言、七个文件**，而且中间三段是"看不见就没事"的
// （DOM 的 data-mention-id → IPC 参数 → 加密明文 → 解密 → emit 形状）。任何一段被改动
// 都不会有编译错误，也不会有测试红 —— 表现是「@ 了我不亮红点」，而这正是本格原来
// 判不到根的那条缺陷（#103）。护栏按形状扫这七处，缺哪一段就点名哪一段。
//
// ⚠️ 刻意只断"接缝在不在"，不断实现细节（不锁参数名顺序之外的东西）。真正的行为判据在
//    protocol 层单测（三态编解码）、messages.test.ts（三态判定）、state.rs（emit 形状）。
test("「有人@我」从输入框到对端、再到气泡的接缝必须齐全（跨语言链条断在中间是无声的）", () => {
  const rootDir = join(import.meta.dirname, "..", "..");
  const SEAMS: [string, string, string][] = [
    ["src/components/chat/MessageComposer.vue", "emit(\"send\", { content: text, kind: k, mentionIds, lang: codeLangOut });", "① 输入框没把名单随 send 交出去"],
    ["src/components/ChatWindow.vue", "await chat.send(convId, content, kind, mentionIds, undefined, lang);", "② 会话窗口收下了名单却没往下传"],
    ["src/stores/useChatStore.ts", "api.sendGroupMessage(convId.slice(6), content, kind, mentionIds", "③ store 发送时丢了这一参"],
    ["src/api/index.ts", "...(mentions ? { mentions } : {})", "④ 门面把『没带』和『空名单』压成了同一种（缺省必须不发这个键）"],
    ["src-tauri/src/commands/group_files.rs", "mentions: Option<Vec<String>>,", "⑤ 命令入口不再收这个参数"],
    ["src-tauri/src/commands/window.rs", "crate::protocol::gossip_plaintext_with_targets(", "⑥ 内核没把名单写进加密明文"],
    ["src-tauri/src/network/transport/gossip.rs", "mention_ids: mentions.as_deref(),", "⑦ 接收端解出来了却没回送给界面"],
    // ↓ #122 新增的三条腿：落点（哪一段算谁）从发送侧算出来、随事件送到界面、并被渲染件真的收下。
    //   这三段每一段被改动都不会有编译错误 —— 断掉的形状是"同名两个人又一起亮"，跟 #103 当初同族。
    ["src-tauri/src/commands/window.rs", "build_mention_targets(&content, ids,", "⑧ 发送侧不再算 @ 的落点（同名两人又分不开）"],
    ["src-tauri/src/network/transport/gossip.rs", "mention_targets: mention_targets.as_deref(),", "⑨ 解出的落点没回送给界面"],
    // ⑩ 原来是气泡里那句 `props.mentionTargets ?? null,`（DUP-06 之后切段循环搬进了
    //   `composables/useMessageSegments`，那句话跟着搬家 ⇒ 单钉气泡那份文件就成了假红）。
    //   现在拆成两格，链子反而更严：气泡必须把输入交给那个家，而**家里**必须真的把落点喂给 linkify。
    ["src/components/message/MessageTextBubble.vue", "useMessageSegments(", "⑩ 气泡不再走那个家 ⇒ 落点没交给切段"],
    ["src/composables/useMessageSegments.ts", "mentionTargets ?? null,", "⑩b 家收了输入却没把落点喂给 linkify ⇒ 同名两人又一起亮"],
    // ↓ #122 第二段（落库）加的两条：落点从"只随本次投递"变成"跟着这一行进库"，
    //   断掉的形状是"重启之后同名两个人又一起亮"——编译期什么都不会说。
    ["src-tauri/src/commands/window.rs", "mention_targets: targets.clone(),", "⑪ 发送侧算出的落点没写进自己那一行（自己发的历史重启后失忆）"],
    ["src-tauri/src/network/transport/gossip.rs", "mention_targets: mention_targets.clone(),", "⑫ 收到的落点没跟着落库 ⇒ 第二段白做"],
  ];
  const missing: string[] = [];
  // chat store 已按职责拆成「入口 + modules」：这条链的 store 那一环可能落在任一模块里，
  // 所以按整份实现（入口 + `stores/chat/*.ts`）检查，而不是只盯入口文件。
  const readSeam = (rel: string) =>
    rel === "src/stores/useChatStore.ts"
      ? readChatStoreSrc(join(rootDir, rel))
      : readFileSync(join(rootDir, rel), "utf8");
  for (const [rel, needle, why] of SEAMS) {
    const code = readSeam(rel);
    if (!code.includes(needle)) missing.push(`${rel} —— ${why}`);
  }
  assert.deepEqual(missing, [], "「@ 了谁」这条链断了：\n" + missing.join("\n"));
  // 非空转：emit 那一腿最容易被顺手改成 `None`，这里当场演一遍"改坏必须报红"
  const broken = SEAMS[6][1].replace("mentions.as_deref()", "None");
  assert.ok(!SEAMS[6][1].includes(broken), "锚点写得太松 ⇒ 改坏了也抓不到");
});

// ---------------- ㉑ 乐观气泡的替换只许一个家（#160 群里发完显示两条） ----------------
//
// 形状：`send()` 先上 `tmp-*` 气泡 → 后端为跨窗口同步加的**自 emit** 把真实记录先落进同一个
// 列表 → invoke 返回后那次"把乐观行换成真实记录"如果是**按位置裸 splice**，就会插进第二份
// 同 `msg_id` 的记录。库里只有一行，所以切一次会话（`loadMessages` 整表重读）又变回一条
// —— 用户看到的正是"发完两条、切一下就好"。
// ⇒ 替换必须按 `msg_id` 认，并且这个判断只许住在 `utils/messages.ts::replaceOptimistic` 一处。
test("乐观→真实的替换必须走那一个纯函数，store 里不许留第二份裸 splice", () => {
  const root = join(import.meta.dirname, "..");
  const store = readChatStoreSrc(join(root, "stores", "useChatStore.ts"));
  const utils = readFileSync(join(root, "utils", "messages.ts"), "utf8");

  assert.ok(
    store.includes("replaceOptimistic(list, msgId, next)"),
    "store 的 replaceMessage 不再调用那个纯函数 ⇒ 时间线里同 msg_id 只许一条这件事没人守",
  );
  // 第二条腿：那份纯函数必须**按 msg_id** 认出"真实记录已经在列表里"并摘掉乐观行，
  // 退化成按位置换就等于把 bug 放回去。
  assert.ok(
    utils.includes("m.msg_id === next.msg_id"),
    "replaceOptimistic 里那条按 msg_id 的吸并分支不见了 ⇒ 自 emit 先到时会插出两条",
  );
  // 分母里必须包含"合规写法不许被抓"：这里用现在这份真源码当阳性对照的反面 ——
  // 裸 splice 那个形状一旦回到 store 就必须被抓到。
  const rawSplice = /= \[\.\.\.list\.slice\(0, i\), merged,/;
  assert.ok(!rawSplice.test(store), "store 里又出现了按位置裸 splice 的替换（第二个家）");
  assert.ok(
    rawSplice.test("messages.value[convId] = [...list.slice(0, i), merged, ...list.slice(i + 1)];"),
    "这台解析器连坏形状都抓不到 ⇒ 上面那句 !test 是空转",
  );
});

// ---------------- ㉒ 对端已读推进的谓词只许一份口径（#161） ----------------
//
// 后端 `src-tauri/src/db/read_receipts.rs::mark_own_messages_read_upto` 是这句判据的家，
// 它的注释就写着"三份副本里取到最弱的那一条就是缺陷"（failed 会被后面那条已读点亮成已读）。
// 前端那份曾经正是只排除 `read` ⇒ 同一条规则两个家、其中一家缺条件。
test("已读回执推进的排除清单在前端只许走那个纯函数，不许再内联一份弱谓词", () => {
  const root = join(import.meta.dirname, "..");
  const store = readChatStoreSrc(join(root, "stores", "useChatStore.ts"));
  const utils = readFileSync(join(root, "utils", "messages.ts"), "utf8");
  assert.ok(store.includes("promoteOnPeerRead(list, myDeviceId.value"), "store 不再走那个家 ⇒ 谓词会分叉");
  for (const k of ["read", "failed", "recalled"]) {
    assert.ok(utils.includes(`"${k}"`), `排除清单里的 ${k} 不见了 ⇒ 后端家那条注释说的缺陷回来了`);
  }
  // 反空转：这条判据必须抓得住"退回内联弱谓词"那个坏形状
  const weak = /m\.status !== "read" && m\.ts <= p\.last_read_ts/;
  assert.ok(!weak.test(store), "store 里又出现内联的弱谓词（只排除 read）");
  assert.ok(weak.test('if (m.sender_id === myDeviceId.value && m.status !== "read" && m.ts <= p.last_read_ts) {'), "这台解析器抓不到坏形状 ⇒ 上面那句 !test 是空转");
});

// 这两条判据都在**源文本**里找形状，而注释里出现被禁的字面量是好事（正是在解释为什么禁）
// ⇒ 必须先剥注释再比（本文件 ⑳ 那处已有同样口径，这里只是把它抽出来给两条共用）。
const stripShapeComments = (s: string): string =>
  s
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/^[ \t]*\/\/.*$/gm, "");
// 对照样本必须三种注释各写一处被禁字面量，同时留一行真代码不许被剥掉：
// 少了任何一种 ⇒ 这条判据会把解释性注释判成违规（假红），多了就变成空转。
{
  const stripped = stripShapeComments(
    '// 原生 <select> 的弹层是系统画的\n/* 同理 <option> 也看不见 */\n<!-- 模板注释里再写一次 <option> -->\nconst keepMe = 1;\n',
  );
  assert.ok(!stripped.includes("<select>"), "行注释没被剥掉 ⇒ 判据会假红在解释上");
  assert.ok(!stripped.includes("<option>"), "块注释或模板注释没被剥掉 ⇒ 判据会假红在解释上");
  assert.ok(stripped.includes("const keepMe"), "剥注释把真代码也吃了 ⇒ 判据变成摆设");
}

// ---------------- ㉓ 详情弹窗的三选一字段只许走那一个共用组件（暗夜下的原生弹层是系统画的） ----------------
//
// 用户 2026-09-30 实测：暗夜模式里展开「类型」下拉，「任务」「缺陷」两行几乎看不见。
// 根因不是配色错，是**渲染者不同**：原生 `<select>` 的弹层由系统画，而我们给控件写了
// `bg-transparent` + 主题文字色 ⇒ 浅底上落近白字，只有当前项因系统反色才读得出来。
// 同弹窗里「状态」早就是自绘菜单（`.gosslan-menu`），一处原生一处自绘才会只坏一半。
test("详情弹窗的三选一字段只许走自绘组件，不许再出现原生 select", () => {
  const root = join(import.meta.dirname, "..");
  // 2026-11-08：字段区拆到 `TodoDetailFields.vue`（弹窗与群任务窗口右栏共用），
  // 判据跟着字段走；同时钉住弹窗确实挂了这份共用字段，避免两个宿主各长一套。
  const dialog = stripShapeComments(readFileSync(join(root, "components", "TodoDetailFields.vue"), "utf8"));
  const shell = stripShapeComments(readFileSync(join(root, "components", "TodoDetailDialog.vue"), "utf8"));
  assert.match(shell, /<TodoDetailFields\b/, "详情弹窗没挂共用字段区 ⇒ 弹窗与右栏会各长一套");
  const pick = stripShapeComments(readFileSync(join(root, "components", "TodoPickField.vue"), "utf8"));
  // 2026-11-05 三件属性统一后：状态/优先级仍走 TodoPickField，类型走 TodoAttrTypeField。
  assert.equal(
    (dialog.match(/<TodoPickField\b/g) ?? []).length,
    2,
    "详情弹窗里 TodoPickField 应当是 2 处（状态 / 优先级）",
  );
  assert.equal(
    (dialog.match(/<TodoAttrTypeField\b/g) ?? []).length,
    1,
    "详情弹窗里的类型必须走统一的 TodoAttrTypeField（关联时间/标签同一套壳）",
  );
  for (const bad of ["<select", "<option"]) {
    assert.ok(!dialog.includes(bad), `详情弹窗又出现了 ${bad} ⇒ 暗夜下那半截看不见的弹层会回来`);
  }
  // 共用组件必须吃主题（自绘菜单），且不许写死色值
  for (const field of [pick, stripShapeComments(readFileSync(join(root, "components", "TodoAttrField.vue"), "utf8"))]) {
    assert.ok(field.includes("gosslan-menu"), "自绘字段不再走 .gosslan-menu ⇒ 观感分叉");
    assert.ok(!/#[0-9a-fA-F]{3,8}\b/.test(field), "自绘字段里出现了写死的十六进制色 ⇒ 暗色档不会跟着变");
  }
  assert.ok(pick.includes("update:modelValue"), "TodoPickField 不再往上抛值 ⇒ 两格点了没反应");
  // 反空转：这台判据必须抓得住"退回原生下拉"那个坏形状
  const native = /<select\b/;
  assert.ok(
    native.test('<select id="todo-category-pick" class="bg-transparent"><option>a</option></select>'),
    "判据抓不到原生 select ⇒ 上面那句 includes 是空转",
  );
});

// ---------------- ㉔ 看板行的类型角标三档一律画（「任务」不许再靠"不画"来降噪） ----------------
//
// 以前只有需求/缺陷画标签，理由是"每行都挂一个灰标签会把区分淹掉"。用户实测的结论相反：
// **没有标签那一档才是最难认的**，扫一眼只能靠猜 ⇒ 三档一律画，「任务」用中性档。
test("看板行的类型角标三档一律画，不许再用「任务不画」降噪", () => {
  const root = join(import.meta.dirname, "..");
  const board = stripShapeComments(readFileSync(join(root, "components", "GroupTasksBoard.vue"), "utf8"));
  const todos = readFileSync(join(root, "utils", "todos.ts"), "utf8");
  assert.ok(
    !/category\s*!==\s*['"]task['"]/.test(board),
    "看板又回到「只有需求/缺陷画角标」⇒ 用户那句「列表上没明显标识、不好区分」就还在",
  );
  assert.ok(board.includes("TODO_CATEGORY_PILL[x.category]"), "看板行的类型角标不再吃那张配色表");
  for (const k of ["task", "requirement", "bug"]) {
    assert.ok(new RegExp(`^\\s*(${k}|"${k}")\\s*:`, "m").test(todos), `配色表里少了 ${k} 那一档`);
  }
  // 反空转：坏形状必须被上面那条正则抓到
  assert.ok(
    /category\s*!==\s*['"]task['"]/.test('<span v-if="x.category !== \'task\'" :class="TODO_CATEGORY_PILL[x.category]">'),
    "判据抓不到「任务不画」那个条件 ⇒ 上面那句 !test 是空转",
  );
});

// ---------------- ㉕ 自绘标题栏压在**一切**内容浮层之上（只有 Toast 可以盖它） ----------------
//
// 真实缺陷（用户 2026-09-30 实测「图片预览独立窗口会遮住头部标题栏关闭最小化那块，应该只在
// 下面内容区」+「所有独立窗口标题栏都不会被内容栏遮住，标题栏优先度最高」）：
// ⑫ 那条只钉住**五个具名**浮层之间的先后，钉不住"第六个浮层随手写个更大的数就把 caption 压下去了"。
// 而 `TitleBar` 原先根本没有 `position`/`z-index` ⇒ 按绘制顺序**任何**定位元素都高于它：
// ✕/− 看不见也点不着，辅助窗那条 caption 还是整扇窗唯一的拖拽区（窗口连移都移不动）。
// 所以这条判据的作用点是**全体 .vue**，不是清单：标题栏必须严格高于除 Toast 外的最大层级，
// 且严格低于 Toast（Toast 是 `pointer-events-none` 的失败反馈，被压住等于没有反馈）。
// 层级一律从源码现算，不在这里抄任何数字 ⇒ 新增浮层抬高自己时会当场红，而不是靠人记得阶梯。
test("自绘标题栏高于一切内容浮层、只低于 Toast（层级从源码现算）", () => {
  const srcDir = join(import.meta.dirname, "..");
  /** 剥注释后取该文件里**所有** z-[NN]（一个文件可能有多处浮层）。 */
  const zsOf = (text: string) =>
    ((stripShapeComments(text).match(/z-\[(\d+)\]/g) ?? []).map((s) => Number(s.slice(3, -1))));

  const titlePath = join(srcDir, "components", "TitleBar.vue");
  const toastPath = join(srcDir, "components", "ToastHud.vue");
  const titleZ = Math.max(...zsOf(readFileSync(titlePath, "utf8")));
  const toastZ = Math.max(...zsOf(readFileSync(toastPath, "utf8")));

  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const content: { file: string; z: number }[] = [];
  for (const f of files) {
    if (f === titlePath || f === toastPath) continue;
    for (const z of zsOf(readFileSync(f, "utf8"))) content.push({ file: f.replace(`${srcDir}/`, ""), z });
  }
  assert.ok(content.length > 0, `一个内容层级都没扫到（${files.length} 个 .vue）⇒ 这条判据在空转`);
  const top = content.reduce((a, b) => (b.z > a.z ? b : a));
  assert.ok(
    titleZ > top.z,
    `标题栏(z-${titleZ}) 被内容浮层压住了：${top.file} 写着 z-[${top.z}] ⇒ caption 的 ✕/− 与唯一拖拽区会看不见点不着`,
  );
  assert.ok(titleZ < toastZ, `Toast(z-${toastZ}) 压不到标题栏(z-${titleZ}) 之上 ⇒ 顶部那条失败提示会被 caption 挡住`);

  // 反空转：① 抬高一档的内容浮层必须被上面那句抓到；② 注释里写的 z-[NN] 不许算数。
  assert.ok(zsOf('<div class="surface-modal fixed inset-0 z-[200]">').includes(200), "现算取不到内容层级 ⇒ 上面那条比较是摆设");
  assert.deepEqual(
    zsOf("<!-- 阶梯里写 z-[200] 只是解释 -->\n/* z-[300] */\n// z-[400]\nconst keep = 'z-[7]';"),
    [7],
    "剥注释没生效 ⇒ 任何一句解释文字都能把这条判据顶红（假红）",
  );
});

// ---------------- ㉖ 群任务那串编号只许由 todoCode 出（字母不落库、短码不落库） ----------------
//
// 用户 2026-09-30 那八条里最容易改坏的是两件"看着无害"的事：
// ① 某个界面自己拼一次 `#N`、或按当前顺序数一个 1..N —— 于是同一条任务在两处显示两个号
//    （看板左列原本就是 ordinals，切一次筛选号就变，正是那条缺陷的形状）；
// ② 把字母或"后四位"这种**显示态**写进载荷/库里 —— 那是第二个事实来源，跨端一旦不一致就再也对不上。
// 所以这条钉的是：字母表 + 位数规则只在 `utils/todos.ts` 一处，三处界面都只许调用 `todoCode`，
// 而线上载荷里根本没有"字母"这一格（规则 7）。
test("群任务编号只有一个家：字母表与缩短规则在 todos.ts，界面只许调用", () => {
  const root = join(import.meta.dirname, "..");
  const todos = stripShapeComments(readFileSync(join(root, "utils", "todos.ts"), "utf8"));
  const protocol = readFileSync(join(root, "..", "src-tauri", "src", "protocol.rs"), "utf8");

  // ① 一个家：字母表、位数上限、算码的函数、会话层那张实时表都只在 utils/todos.ts
  for (const shape of ["TODO_CATEGORY_LETTER", "TODO_CODE_DIGITS", "export function todoCode", "export function todoLiveMap"]) {
    assert.ok(todos.includes(shape), `utils/todos.ts 里少了 ${shape} ⇒ 编号口径没有家了`);
  }
  for (const k of ["task", "requirement", "bug"]) {
    assert.ok(
      new RegExp(`^\\s*(${k}|"${k}")\\s*:`, "m").test(todos),
      `字母表里少了 ${k} 那一档 ⇒ 该类型的新任务会整个不出码`,
    );
  }

  // ② 三处界面（卡片 / 看板 / 详情）只许取用，不许各拼一份
  for (const rel of ["components/TodoCardBubble.vue", "components/GroupTasksBoard.vue", "components/TodoDetailDialog.vue"]) {
    const src = stripShapeComments(readFileSync(join(root, rel), "utf8"));
    assert.ok(/todoCode\(/.test(src), `${rel} 不再通过 todoCode 取编号 ⇒ 显示口径出现第二份`);
    assert.ok(!/#\$\{/.test(src), `${rel} 又手写了一次「# + 号」那种前缀`);
    assert.ok(!/\bordinals\b/.test(src), `${rel} 把位置序号当编号用了 ⇒ 切一次筛选同一条任务就换号`);
    assert.ok(!/TODO_CODE_DIGITS/.test(src), `${rel} 自己数了位数 ⇒ 缩短规则会有两份`);
  }

  // ③ 字母与短码都是**现推的显示态**：线上载荷里根本没有这一格
  assert.ok(!/\bletter\b/.test(protocol), "群任务载荷里出现了 letter ⇒ 字母变成第二个事实来源");
  assert.ok(/pub number: i64,/.test(protocol), "载荷里的 number 不再是那个完整数字 ⇒ 编号口径被动过");

  // 反空转：三种坏形状必须被上面那几条抓到
  assert.ok(/#\$\{/.test("const t = `#" + "${item.number} `;"), "抓不到手写前缀 ⇒ 那句 !test 是空转");
  assert.ok(/\bordinals\b/.test("const ordinals = computed(() => new Map());"), "抓不到位置序号 ⇒ 那句 !test 是空转");
  assert.ok(/\bletter\b/.test("pub letter: String,"), "抓不到载荷里的 letter ⇒ 那句 !test 是空转");
});

/**
 * 本人头像只有**一个**渲染组件（`SelfAvatar`），每个界面只画一份。
 *
 * 真实现场（2026-10-07 用户报）：同一个账号在三个地方三张脸 ——
 * 桌面导航栏是 emoji 小动物、移动端「我的」页顶部是 lucide 的 `UserCircle`（"一个蓝色的图标"）、
 * 资料页虽是 emoji 却被一层常显的红色相机蒙版整个盖住（"一个红色的卡片"）。
 * 这类缺陷**编译过、门禁绿、只有肉眼看得出**，所以必须机器盯。
 *
 * 两条一起用：正向钉"消费点都在"，反向钉"rail 没有第二份身份"。
 * 只写正向会漏掉"新站点又手写一份"；只写反向会漏掉"某处被改成不渲染头像"。
 */
test("本人头像只走 SelfAvatar，且只在标题栏 / 设置页各一处", () => {
  const srcDir = join(import.meta.dirname, "..");
  // 2026-11-06 改版：rail 顶部的本人头像上移到主窗口标题栏（画板 me 位）。
  // 仍是「都走 SelfAvatar」，但同一身份不再在 rail 里重复画第二份。
  // ⚠️ 2026-11-06（第 6 段验收抓到的空转）：这里原来只断言「文件里出现过 `<SelfAvatar`」，
  // 而标题栏那一处（h-6）本身就让断言恒真 ⇒ 「我的」页那处被删掉也照样绿。
  // 现在正向钉**两处具体落点**，注入用例才能真的触发（反例自证由 verify 的非空转步骤跑）。
  const surfaces = [
    {
      rel: "layouts/ResponsiveLayout.vue",
      // 标题栏 me 位（28px 档；2026-11-06 对稿按画板 `.me` 28×28 由 24 抬到这里，
      // 锚点随被钉住的值一起搬；2026-11-07 起尺寸读同源 token `--gosslan-caption-avatar`）
      re: /<SelfAvatar class="h-\[var\(--gosslan-caption-avatar\)\] w-\[var\(--gosslan-caption-avatar\)\] rounded-full" \/>/,
    },
    {
      rel: "layouts/ResponsiveLayout.vue",
      // 「我的」页身份卡（56px 档）
      re: /<SelfAvatar class="h-14 w-14 shrink-0 rounded-full" \/>/,
    },
    { rel: "components/settings/ProfileSection.vue", re: /<SelfAvatar\b/ },
  ];
  for (const { rel, re } of surfaces) {
    const src = readFileSync(join(srcDir, rel), "utf8");
    assert.match(src, /import SelfAvatar from "@\/components\/SelfAvatar\.vue";/, `${rel} 必须 import SelfAvatar`);
    assert.match(src, re, `${rel} 必须用 <SelfAvatar> 渲染本人头像`);
  }
  // 反例自证：rail 里塞回 <SelfAvatar> 就是第二份身份，必须报。
  const rail = readFileSync(join(srcDir, "components", "NavRail.vue"), "utf8");
  assert.doesNotMatch(rail, /<SelfAvatar\b/, "NavRail 不该再渲染本人头像（重复身份）");
});

/**
 * **头像框只有一个家**（2026-10-29 审计 DUP-08）。
 *
 * 原先 13 个组件各写一遍 `gosslan-avatar-box` + `gosslan-avatar-emoji`，圆角漂成 3 种
 * （token / rounded-full / 完全没圆角）。这类重复不会报错，只会表现成
 * "同一个 app 里同一个人为了三张脸 / 某一处头像没裁圆"。
 */
test("头像框只许住在 ui/AvatarBox.vue：别处再写一份盒子必须报（正控）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const boxes = files.filter((f) => /class="gosslan-avatar-box/.test(readFileSync(f, "utf8")));
  const rels = boxes.map((f) => f.slice(srcDir.length + 1).replaceAll("\\", "/")).sort();
  assert.deepEqual(rels, ["components/ui/AvatarBox.vue"],
    `gosslan-avatar-box 又长出第二份：${rels.join(", ")}`);
  // 正控：往真组件里塞一份盒子，扫描器必须读得出来（不是"扫到 0 处所以恒真"）
  const real = readFileSync(join(srcDir, "components", "AddFriendModal.vue"), "utf8");
  const mutated = real.replace("<template>", '<template>\n  <div class="gosslan-avatar-box" />');
  assert.equal(/class="gosslan-avatar-box/.test(mutated), true, "盒子写回模板里必须被这条判据看见");
});

/**
 * 调用点不许再自己写圆角档位，也不许给"本人头像"喂它没有的 prop。
 * 后一条是真缺陷的形状：`<SelfAvatar :src :size>` 里那两个 prop 都不存在 ⇒ Vue 把它们当
 * 普通属性落到根元素 ⇒ 尺寸类没人给 ⇒ 那一列头像塌成零尺寸，而且画的是**本机自己**的脸。
 */
test("AvatarBox 的档位只能三选一；SelfAvatar 不许被喂不存在的 prop", () => {
  const srcDir = join(import.meta.dirname, "..");
  const bad: string[] = [];
  for (const f of collectVueFiles(srcDir)) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (rel.endsWith("ui/AvatarBox.vue")) continue;
    const src = readFileSync(f, "utf8");
    for (const m of src.matchAll(/<AvatarBox\b[\s\S]*?\/>/g)) {
      if (/rounded-/.test(m[0])) bad.push(`${rel} 调用点自己写 rounded-*（档位归 round prop）`);
      const round = /round="([^"]+)"/.exec(m[0]);
      if (round && !["token", "full", "none"].includes(round[1])) {
        bad.push(`${rel} round="${round[1]}" 不是三个档之一`);
      }
    }
    for (const m of src.matchAll(/<SelfAvatar\b[^>]*\/(?:>|>)/g)) {
      if (/:src=|:size=/.test(m[0])) {
        bad.push(`${rel} 给 SelfAvatar 喂了它没有的 prop（${m[0].trim().slice(0, 60)}…）`);
      }
    }
  }
  assert.deepEqual(bad, [], bad.join("\n"));
});

test("SelfAvatar 的那个「唯一数据源」确实是 store，不是各自传进来的 prop", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "components", "SelfAvatar.vue"), "utf8");
  // 图片与默认脸都从 useAppStore 的 device 现读 —— 这是"三处同一个数据源"这句话的落点。
  assert.match(src, /const src = computed\(\(\) =>/, "图片要有唯一的取值口");
  assert.match(src, /app\.device\?\.avatar/, "图片必须来自 app.device.avatar");
  assert.match(src, /const seedKey = computed\(\(\) => app\.device\?\.device_id \|\| app\.device\?\.nickname \|\| null\)/,
    "默认脸的种子键必须来自 store 的 device_id（不许用调用点手里那份未保存的昵称）");
  // 反空转：这条判据读的是真文件；若 SelfAvatar 被改名/删掉，上面几条会一起红，
  // 而不是"扫到 0 处所以恒真"。
  // 2026-10-29 审计 DUP-08：盒子与 emoji 的画法搬进唯一的家 `ui/AvatarBox.vue`，
  // 所以这里钉的是"SelfAvatar 必须走那个家"，而不是它自己带 gosslan-avatar-box。
  assert.match(src, /import AvatarBox from "@\/components\/ui\/AvatarBox\.vue";/, "必须 import 那个唯一的家");
  assert.match(src, /<AvatarBox\b[^>]*:id="seedKey"/, "本人头像必须把 seedKey 交给那个家");
  assert.doesNotMatch(src, /class="gosslan-avatar-box/, "SelfAvatar 自己不许再画盒子（那是第二份形状）");
});

/**
 * 默认头像选择器（用户 2026-10-22：「自己搭配就用你随机的算法里的数据列出来…不要太开放」）。
 *
 * 钉三件事：
 *   ① 选项网格读 `avatarSeed.ts` 的清单常量，模板里不许再手抄一份清单；
 *   ② 随机走 `randomAvatarPair`（同一张组合表），不是模板里另写一个 Math.random；
 *   ③ 资料页确认后复用 `persistProfile`（既有 updateProfile 链路），不新开命令/字段。
 * 另钉：自定义色只能走原生取色器（唯一 input），不许退化成自由文本输入。
 * 读的是真文件：改名/删文件会直接抛，不会"扫到 0 处所以恒真"。
 */
test("默认头像选择器：选项网格来自派生清单（含自定义色），确认走既有资料保存链路", () => {
  const root = join(import.meta.dirname, "..");
  const dialog = readFileSync(join(root, "components", "settings", "AvatarPresetDialog.vue"), "utf8");
  assert.match(dialog, /v-for="e in AVATAR_EMOJIS"/, "表情网格必须遍历派生清单");
  assert.match(dialog, /v-for="c in AVATAR_BACKGROUNDS"/, "颜色网格必须遍历派生清单");
  assert.match(dialog, /randomAvatarPair\(selection\.value\)/, "随机必须走同一份组合表");
  assert.equal((dialog.match(/:aria-pressed=/g) ?? []).length, 3, "表情/调色板/自定义色都要报告选中态");
  // 仍然"不要太开放"：没有自由文本输入；唯一的 input 是浏览器原生取色器（自定义色）。
  assert.equal((dialog.match(/<input\b/g) ?? []).length, 1, "只允许一个取色器 input");
  assert.match(dialog, /type="color"/, "自定义色必须走原生取色器");
  assert.doesNotMatch(dialog, /<input[^>]*type="(?:text|search|email|number)"/, "不许出现自由文本输入");
  // 预览固定、只滚选项（用户 2026-10-22）：预览必须在 BaseModal 的 header 插槽里，
  // 不能和选项共用一条滚动区；否则往下翻选项时头像预览会被卷走。
  const modal = readFileSync(join(root, "components", "BaseModal.vue"), "utf8");
  assert.match(modal, /<slot name="header" \/>/, "BaseModal 必须提供固定 header 插槽");
  assert.match(dialog, /<template #header>/, "预览必须放进 header 插槽");
  assert.match(dialog, /data-avatar-options/, "选项区要有可定位的容器（探针也读它）");
  // 选中环画在按钮内部：第一/最后一列贴着滚动区边缘时，外圈会被裁掉（用户截图）。
  assert.equal((dialog.match(/ring-inset/g) ?? []).length, 3, "表情/色块/自定义色的选中环都要 ring-inset");
  assert.doesNotMatch(dialog, /ring-offset/, "选中环不许再用 ring-offset（会被滚动区裁）");
  assert.match(dialog, /justify-center/, "不满一行的选项要居中，而不是整排往左挤");

  const profile = readFileSync(join(root, "components", "settings", "ProfileSection.vue"), "utf8");
  // 资料页对齐（用户 2026-10-22）：头像收到 64px，与右侧「输入行 + 按钮行」视觉同高并居中。
  assert.match(profile, /data-profile-avatar/, "头像框要有可量测的定位点");
  assert.match(profile, /data-profile-fields/, "右侧字段要有可量测的定位点");
  // 卡片内边距已收进 `settings-card-row`（㊶，16 四边）；这一格守的是「垂直居中 + gap-4」，
  // padding 不再由本行携带，所以锚点跟着源码一起搬到新形状上（判据搬迁同时搬锚点）。
  assert.match(profile, /settings-card-row flex items-center gap-4/, "头像与右侧必须垂直居中（两者高度已压到接近）");
  assert.match(profile, /class="h-16 w-16/, "头像 64px 才与右侧两行同高");
  const at = profile.indexOf("async function onPresetApply");
  assert.ok(at > 0, "找不到 onPresetApply —— 资料页没有接上默认头像");
  const body = profile.slice(at, profile.indexOf("\n}", at));
  assert.match(body, /avatarPresetDataUrl\(seed\)/, "确认时必须把组合编码成头像");
  assert.match(body, /await persistProfile\(name\)/, "必须复用既有资料保存链路");
  assert.doesNotMatch(body, /api\.[a-zA-Z]+\(/, "不许为默认头像另开一条后端命令");
  assert.match(profile, /parseAvatarPreset\(avatar\.value\)/, "再次打开时要还原当前选中的组合");
});

// ---------------- ㉗ 搜索结果行只许走那一份「kind → 人话」，不许铺载荷原文 ----------------
//
// 用户 2026-10-09：「搜索界面搜索列表显示的都是 json」。887477e 那次只堵了**本机不认识**的
// kind，而 image / file / merge / todo / poll / announcement 这六种**认识**的 kind 载荷本来就是
// JSON，检索页当时仍然直接铺 `content` ⇒ 六种里任何一种命中都是一屏花括号。
// 判据钉的是"这一行有没有过 `previewBody`"，不是"有没有出现 m.content"——
// 后者是取值口，永远要在（传给 previewBody 的就是它）。
test("搜索结果行必须过 previewBody，不许直接铺载荷", () => {
  const root = join(import.meta.dirname, "..");
  const src = stripShapeComments(
    readFileSync(join(root, "components", "search", "ChatSearchDialog.vue"), "utf8"),
  );
  assert.ok(
    /previewBody\(\s*m\.kind,\s*m\.content/.test(src),
    "检索行不再走 previewBody 那份唯一的「kind → 人话」⇒ 卡片 kind 的 JSON 会回到界面上",
  );
  // 三种"把载荷原样交出去"的写法一律禁止（返回、三元的一支、直接插值）
  for (const bad of [/return\s+m\.content\s*[;\n]/, /\?\s*m\.content\s*:/, /\{\{\s*m\.content\s*\}\}/]) {
    assert.ok(!bad.test(src), `检索行又把载荷原文直接交给了界面：${bad}`);
  }
  // 反空转：上面三条必须抓得住修复前那一行的真实形状
  const before = "return isKnownKind(m.kind) ? m.content : UNSUPPORTED_KIND_LABEL;";
  assert.ok(/\?\s*m\.content\s*:/.test(before), "判据抓不到修复前那一行 ⇒ 上面那句 !test 是空转");
  assert.ok(!/previewBody\(/.test(before), "正向那条也一样，改回去要能红");
});

// ---------------- ㉘ 自绘菜单必须成对写 surface-float ----------------
test("findMenuWithoutSurface 认容器、不认菜单项", () => {
  const bad = findMenuWithoutSurface('<div class="gosslan-menu absolute right-0 top-9 z-20"></div>');
  assert.equal(bad.length, 1, "缺底的容器必须报出来");
  assert.equal(findMenuWithoutSurface('<div class="gosslan-menu surface-float fixed z-[70]"></div>').length, 0);
  assert.equal(
    findMenuWithoutSurface('<button class="gosslan-menu-item"></button>\n<div class="gosslan-menu-hint px-2"></div>').length,
    0,
    "按子串匹配会把菜单项当成容器 ⇒ 全站假红",
  );
});

test("src 下所有自绘菜单都带了不透明底", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findMenuWithoutSurface(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `发现没有不透明底的自绘菜单：\n${bad.join("\n")}`);
});

// ---------------- ㉙ 看板行首那两枚图标三档一律画（优先级与类型各一枚） ----------------
//
// 用户 2026-10-09：「任务列表的前面可以加一些小图标，显示出优先级 类型各种不同的区别」。
// 落点之前是空的：优先级在看板上**完全不显示**（只有聊天气泡里那一行文字），
// 类型只藏在编号首字母 T/R/B 里。两档都"缺省那一格不画"是最容易滑回去的写法 ——
// 2026-09-30 在类型角标上已经为这件事被纠正过一次（㉔），所以这条与它同族、一起钉。
test("看板行首的优先级与类型图标三档一律画，不许给缺省档留空", () => {
  const root = join(import.meta.dirname, "..");
  const board = stripShapeComments(readFileSync(join(root, "components", "GroupTasksBoard.vue"), "utf8"));
  const todos = readFileSync(join(root, "utils", "todos.ts"), "utf8");
  assert.ok(board.includes("PRIORITY_ICON[x.priority]"), "行首不再画优先级图标");
  assert.ok(board.includes("CATEGORY_ICON[x.category]"), "行首不再画类型图标");
  // ⚠️ 这里**不能**用"文件里不许出现 category === / priority !=="那种宽尺子：
  //   `canClaim` 里那句 `x.category === "requirement"`（认领只开给需求）是正当条件，
  //   第一版就是被它判成红的 —— 尺子宽到会咬合规写法，下一个人的处置是把它改松，
  //   那条判据就没了。所以只圈这两枚图标**自己那一段**，看它有没有被 v-if / v-show 挡起来。
  // 类型那枚的悬停词走 categoryText(x)（custom 档要显示用户输入的名字，不能写死枚举文案）。
  const iconRegion = (marker: string): string => {
    const at = board.indexOf(marker);
    assert.ok(at >= 0, `行首少了 ${marker} 那一枚（连悬停词都不在了）`);
    const start = board.lastIndexOf("<span", at);
    const end = board.indexOf("</span>", at);
    assert.ok(start >= 0 && end > start, `${marker} 那一枚的元素形状读不出来`);
    return board.slice(start, end);
  };
  assert.ok(
    !/v-if|v-show/.test(iconRegion(':title="t(TODO_PRIORITY_LABEL_KEY[')),
    "TODO_PRIORITY_LABEL_KEY 那一枚被条件化了 ⇒ 缺省档又变成“扫一眼靠猜”",
  );
  assert.ok(
    !/v-if|v-show/.test(iconRegion(':title="categoryText(x)"')),
    "TODO_CATEGORY 那一枚被条件化了 ⇒ 缺省档又变成“扫一眼靠猜”（㉔ 那次已经纠正过一回）",
  );
  for (const map of ["TODO_PRIORITY_ICON_CLASS", "TODO_CATEGORY_ICON_CLASS"]) {
    const at = todos.indexOf(`export const ${map}`);
    assert.ok(at >= 0, `${map} 不在了`);
    // 只取那张表的**字面量本身**（到第一个顶格 `};` 为止）。按固定长度切会吃进下一张表，
    // 于是"这张表少一档、下一张表里有那一档"也能通过 —— 分母松了就等于没判。
    const body = todos.slice(at, at + 1200).split("\n};")[0];
    for (const k of map.includes("PRIORITY") ? ["high", "normal", "low"] : ["task", "requirement", "bug", "custom"]) {
      assert.ok(
        new RegExp(`^\\s*(${k}|"${k}")\\s*:`, "m").test(body),
        `${map} 里少了 ${k} 那一档`,
      );
    }
  }
  // 反空转，两个方向都要：
  // ① 坏形状（把某一枚挡起来）必须被抓到；② 别处的正当条件（`canClaim` 那句 category ===）
  //    不许被抓到 —— 少了这半边，"把尺子改松"就是下一个人的出路。
  const lie =
    '<span v-if="x.priority !== \'high\'" :title="t(TODO_PRIORITY_LABEL_KEY[x.priority])"><component/></span>';
  assert.ok(/v-if|v-show/.test(lie), "抓不到条件化写法 ⇒ 上面那两条 !test 是空转");
  // 映射表已改成 `Icon.vue` 的 registry 键（字符串）。写错一个键 = 那一格静默不渲染，
  // 界面上只是"少个小图标"，没有任何东西报错 ⇒ 这里把两张表的取值逐个钉成
  // "确实在 iconRegistry.ts 的键表里"。
  const registry = readFileSync(join(root, "components", "ui", "iconRegistry.ts"), "utf8");
  const registryKeys = new Set(
    [...registry.matchAll(/^\s*"([a-z0-9-]+)":\s*[A-Za-z]/gm)].map((m) => m[1]),
  );
  assert.ok(registryKeys.size >= 50, `只解析出 ${registryKeys.size} 个 registry 键 ⇒ 键表形状变了，这条在测空气`);
  for (const mapName of ["PRIORITY_ICON", "CATEGORY_ICON"]) {
    const at = board.indexOf(`const ${mapName}:`);
    assert.ok(at >= 0, `${mapName} 不在了`);
    const body = board.slice(at, at + 400).split("\n};")[0];
    const used = [...body.matchAll(/:\s*"([a-z0-9-]+)"\s*,/g)].map((m) => m[1]);
    // 优先级三档；类型四档（任务/需求/缺陷/自定义）。少一个 = 新档位静默没图标。
    const expected = mapName === "PRIORITY_ICON" ? 3 : 4;
    assert.ok(used.length === expected, `${mapName} 只数到 ${used.length} 个取值（应当是 ${expected} 档）`);
    for (const name of used) {
      assert.ok(registryKeys.has(name), `${mapName} 用了 "${name}"，但 registry 里没有这个键 ⇒ 那一格静默不渲染`);
    }
  }
  // 反空转：上面那条必须抓得住"键不在 registry"这个坏形状
  const lieVals = [...'x: "not-in-registry",'.matchAll(/:\s*"([a-z0-9-]+)"\s*,/g)].map((m) => m[1]);
  assert.ok(
    lieVals[0] === "not-in-registry" && !registryKeys.has("not-in-registry"),
    "抓不到 registry 里没有的键 ⇒ 空转",
  );
  // 反空转的另一半：`canClaim` 那种正当条件不许被上面的图标判据抓到（它读的是图标那一段）
  assert.ok(
    !/v-if|v-show/.test('return x.category === "requirement" && !x.archived;'),
    "宽尺子（把整个文件当分母）不许回来",
  );
});

// ---------------- ㉛ 整屏形态写了顶部安全区就必须也写底部（roadmap N16） ----------------

test("N16 形状：只写 pt-[env(safe-area-inset-top)] 的整屏形态要报出来", () => {
  const buggy = `<template>
  <div class="fixed inset-0 z-[60] flex flex-col bg-x pt-[env(safe-area-inset-top)]">
    <div class="min-h-0 flex-1 overflow-y-auto p-3"><slot /></div>
  </div>
</template>`;
  const issues = findTopInsetWithoutBottomInset(buggy);
  assert.equal(issues.length, 1, "只让开顶部的那一种形状必须报 1 条");
  assert.match(issues[0].message, /Home Indicator/);
});

test("N16 合规写法两种都不报（分母要含合规形状，否则判据自己空转）", () => {
  const withUtility = `<template><div class="fixed inset-0 pt-[env(safe-area-inset-top)]">
  <div class="min-h-0 flex-1 overflow-y-auto safe-bottom"><slot /></div></div></template>`;
  const withMax = `<template><div class="fixed inset-0 pt-[env(safe-area-inset-top)]">
  <div class="p-4 pb-[max(env(safe-area-inset-bottom),1rem)]"><slot /></div></div></template>`;
  assert.deepEqual(findTopInsetWithoutBottomInset(withUtility), [], ".safe-bottom 这条既有写法要算合规");
  assert.deepEqual(findTopInsetWithoutBottomInset(withMax), [], "max() 这条既有写法要算合规（ActionSheet 早就在用）");
});

test("N16 的分母不收 :style 写法，也不收带 safe-area-ok 的文件", () => {
  const styleForm = `<template><div :style="{ top: 'calc(env(safe-area-inset-top, 0px) + 1rem)' }" /></template>`;
  assert.deepEqual(findTopInsetWithoutBottomInset(styleForm), [], "ToastHud 那种飘条只写顶部是**对的** ⇒ 不许误报");
  const opted = `<template><div class="fixed inset-0 pt-[env(safe-area-inset-top)]" /></template> <!-- safe-area-ok -->`;
  assert.deepEqual(findTopInsetWithoutBottomInset(opted), [], "逃生阀要走得通");
});

test("真实树：每个写了顶部安全区的 .vue 都也写了底部（分母现算并打印）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const sites: string[] = [];
  const bad: string[] = [];
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (!/pt-\[(?:env\(safe-area-inset-top|var\(--gosslan-inset-top\))/.test(src)) continue;
    sites.push(rel);
    for (const issue of findTopInsetWithoutBottomInset(src)) {
      bad.push(`${rel}:${issue.line}  ${issue.message.slice(0, 40)}`);
    }
  }
  sites.sort();
  bad.sort();
  // 分母自己打印：数到 0 就是尺子坏了（这三处 = MobilePageFrame / FavoritePanel / BaseModal）
  assert.ok(sites.length >= 3, `现读只有 ${sites.length} 个文件写了整屏顶部安全区，尺子大概失效了：\n${sites.join("\n")}`);
  assert.deepEqual(bad, [], `有整屏形态没让开底部安全区：\n${bad.join("\n")}\n消费者：${sites.join(", ")}`);
});

test("N22 形状：缺哪个报哪个（两个都缺报两个）", () => {
  const both = findMessageImageWithoutFetchHint('<template>\n  <img alt="" src="a.png" />\n</template>');
  assert.equal(both.length, 1);
  assert.match(both[0].message, /loading="lazy"/);
  assert.match(both[0].message, /decoding="async"/);
  const half = findMessageImageWithoutFetchHint('<template>\n  <img loading="lazy" alt="" src="a.png" />\n</template>');
  assert.equal(half.length, 1);
  assert.match(half[0].message, /decoding="async"/);
  assert.doesNotMatch(half[0].message, /loading="lazy" 和/);
});

test("N22 合规写法、注释里的 <img>、逃生阀都不报（分母不能被 prose 撑大）", () => {
  const ok = '<template>\n  <img loading="lazy" decoding="async" alt="" src="a.png" />\n</template>';
  assert.deepEqual(findMessageImageWithoutFetchHint(ok), []);
  const prose = '<script>\n/** 此时 <img src> 直接报 error，所以换 :key */\n</script>\n<template>\n  <img loading="lazy" decoding="async" src="a.png" />\n</template>';
  assert.deepEqual(findMessageImageWithoutFetchHint(prose), [], "文档注释里提一句 <img> 不该被数进分母");
  const opted = '<template>\n  <!-- img-eager-ok -->\n  <img src="a.png" />\n</template>';
  assert.deepEqual(findMessageImageWithoutFetchHint(opted), [], "逃生阀要走得通");
});

test("N22 属性值里的 > 不许截断标签（截断会把合规的报成缺）", () => {
  const t = "<template>\n  <img :style='{ cursor: scale > 1 ? 2 : 1 }' loading='lazy' decoding='async' src='a.png' />\n</template>";
  assert.deepEqual(findMessageImageWithoutFetchHint(t), []);
  assert.equal(findImgTags(t).length, 1, "扫描器自己也只该数到 1 条");
});

test("真实树：src/components/message 下每条 <img> 都带两个 hint（分母现算并打印）", () => {
  const dir = join(import.meta.dirname, "..", "components", "message");
  // 头像框在 2026-10-29 从各组件搬进唯一的家 `ui/AvatarBox.vue`，它那份 `<img>` 原本就住在这条
  // 尺子扫过的目录里（MessageAvatar / ForwardModal）⇒ 扫描集必须跟着把它收进来，
  // 否则"搬家"会把这条不变量的覆盖面悄悄削掉一圈。
  const homeFile = join(import.meta.dirname, "..", "components", "ui", "AvatarBox.vue");
  const files = [...collectVueFiles(dir), homeFile];
  const sites: string[] = [];
  const bad: string[] = [];
  const exemptNames: string[] = [];
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    const n = findImgTags(src).length;
    if (n === 0) continue;
    const rel = f.startsWith(dir) ? f.slice(dir.length + 1).replaceAll("\\", "/") : "ui/AvatarBox.vue";
    sites.push(`${rel}=${n}`);
    if (src.includes("img-eager-ok")) { exemptNames.push(rel); continue; }
    for (const issue of findMessageImageWithoutFetchHint(src)) {
      bad.push(`${rel}:${issue.line} ${issue.message.slice(0, 46)}`);
    }
  }
  sites.sort();
  bad.sort();
  exemptNames.sort();
  assert.ok(sites.length >= 7, `message/（含头像框那个家）的 <img> 只数到 ${sites.length} 份，尺子大概失效了：\n${sites.join("\n")}`);
  assert.deepEqual(bad, [], `有消息图缺 fetch hint：\n${bad.join("\n")}`);
  // 豁免只有两支且理由都必须写在组件里：
  // - ImageLightbox：用户主动点开的整屏大图，懒加载只会让它更晚出现；
  // - MessageImageBubble：图在自身 @load 之前 display:none，lazy 会让它永不发请求（死锁，v4.35.2 真根因）。
  assert.deepEqual(exemptNames, ["ImageLightbox.vue", "MessageImageBubble.vue"],
    `显式豁免的两份必须是 ImageLightbox 与 MessageImageBubble，现数 ${JSON.stringify(exemptNames)}`);
  console.log(`· 真实树 <img> 分母（含 ui/AvatarBox.vue）：${sites.length} 份文件 / 共 ${sites.reduce((a, s) => a + Number(s.split("=")[1]), 0)} 条标签，豁免 ${exemptNames.length} 份（${exemptNames.join("、")}）`);
});

test("N21 判据：列表型 prop 的绑定里出现空数组字面量必须报（正向）", () => {
  const bad = [
    '<template><MessageItem :reactions="map.get(id) ?? []" /></template>',
    '<template><MessageItem :group-reader-ids="isGroup ? ids(g, ts) : []" /></template>',
    '<template><MessageReactionBar :chips="reactions ?? []" /></template>',
  ].join("\n");
  const issues = findFreshEmptyArrayProp(bad);
  assert.equal(issues.length, 3, `三处字面量该报三条，现数 ${issues.length}`);
  assert.ok(issues.every((i) => i.line > 0), '每条都要带行号');
});

test("N21 判据：引共享常量 / 非名单 prop / 注释里的字面量都不报（反面三例）", () => {
  assert.deepEqual(findFreshEmptyArrayProp('<template><MessageItem :reactions="map.get(id) ?? EMPTY_REACTION_CHIPS" /></template>'), []);
  assert.deepEqual(findFreshEmptyArrayProp('<template><Foo :rows="[]"/></template>'), [], "rows 不在名单里 ⇒ 不误伤别处");
  assert.deepEqual(findFreshEmptyArrayProp("<template>\n<!-- :reactions=\"x ?? []\" 说明文字 -->\n</template>"), []);
});

test("N21 真实树：消息行调用点上这些绑定一个都不许带空数组字面量（分母与阳性对照现数）", () => {
  const rel = ["components/ChatWindow.vue", "components/MessageItem.vue"];
  let bindings = 0;
  const bad: string[] = [];
  for (const r of rel) {
    const src = readFileSync(join(import.meta.dirname, "..", r), "utf8");
    const n = countListPropBindings(src);
    bindings += n;
    for (const issue of findFreshEmptyArrayProp(src)) bad.push(`${r}:${issue.line}`);
  }
  assert.ok(bindings >= 4, `两个文件里只数到 ${bindings} 个列表型 prop 绑定 ⇒ 属性大概被改名了，这条判据现在是瞎的`);
  assert.deepEqual(bad, [], `消息行调用点又出现空数组字面量：\n${bad.join("\n")}`);
  console.log(`· N21 真实树分母：${rel.length} 份文件 / ${bindings} 个列表型 prop 绑定，全部引共享常量`);
});

// ---------------- ㉞ 图片盒高度只从 previewMetrics 取（roadmap N22） ----------------

test("㉞ 正向：图片盒写了高度工具类必须报，估算端自留一份也要报", () => {
  const bubble = `<script setup lang="ts">
import { IMAGE_BUBBLE_HEIGHT, IMAGE_PLACEHOLDER_HEIGHT } from "@/utils/previewMetrics";
</script>
<template>
  <div class="relative w-52 max-w-full overflow-hidden">
    <div v-if="state !== 'loaded'" class="flex h-32 w-full items-center bg-[var(--gosslan-hover)]" />
    <img loading="lazy" decoding="async" class="block max-h-72 w-full object-contain" />
  </div>
</template>`;
  const issues = checkImageBubbleHeightSources(bubble, "export const x = 1;");
  assert.equal(issues.length, 2, `骨架与 <img> 各一条，现数 ${issues.length}`);
  assert.ok(issues.every((i) => i.line > 0), "每条都要带行号");
  assert.match(issues[0].message, /h-32/);
  assert.match(issues[1].message, /max-h-72/);

  const est = "const IMAGE_BUBBLE = 288;\nexport function f() { return IMAGE_BUBBLE; }";
  const clean = '<template><div class="flex w-full items-center" /></template>\nimport { IMAGE_BUBBLE_HEIGHT } from "@/utils/previewMetrics";';
  const withEst = checkImageBubbleHeightSources(clean, est);
  assert.equal(withEst.length, 1, `估算端那份副本该报一条，现数 ${withEst.length}`);
  assert.match(withEst[0].message, /估算端又定义了一份本地图片高度常量/);
});

test("㉞ 反面：从常量取高度 / 图标用 size-* / 注释里的写法 / 逃生阀 —— 都不许报", () => {
  const ok = `<script setup lang="ts">
import { IMAGE_BUBBLE_HEIGHT, IMAGE_PLACEHOLDER_HEIGHT } from "@/utils/previewMetrics";
</script>
<template>
  <div class="relative w-52 max-w-full overflow-hidden">
    <!-- 旧写法：class="h-32"，已改走常量 -->
    <div v-if="state !== 'loaded'" class="flex w-full items-center" :style="{ height: '288px' }">
      <ImageIcon class="size-6 animate-pulse opacity-40" />
    </div>
    <img loading="lazy" decoding="async" class="block w-full object-contain" />
  </div>
</template>`;
  assert.deepEqual(checkImageBubbleHeightSources(ok, "export const a = 1;"), []);
  const opted = "<!-- image-height-ok -->\n" + ok.replace('class="flex w-full items-center"', 'class="flex h-32 w-full items-center"');
  assert.deepEqual(checkImageBubbleHeightSources(opted, "export const a = 1;").filter((i) => /高度工具类/.test(i.message)), [],
    "注释里的字面量与逃生阀那条都不该算");
});

test("㉞ 真实树：MessageImageBubble 与 messageHeight 现在这一份必须合规（分母现数）", () => {
  const root = join(import.meta.dirname, "..");
  const bubble = readFileSync(join(root, "components/message/MessageImageBubble.vue"), "utf8");
  const est = readFileSync(join(root, "utils/messageHeight.ts"), "utf8");
  const metrics = readFileSync(join(root, "utils/previewMetrics.ts"), "utf8");
  const attrs = countClassAttrs(bubble);
  assert.ok(attrs >= 5, `图片盒那份组件只数到 ${attrs} 个 class 属性 ⇒ 模板大概被改名了，这条判据现在是瞎的`);
  assert.deepEqual(checkImageBubbleHeightSources(bubble, est), []);
  // 常量本身必须是"三者同一个数"：估算端与渲染端引的是同一个名字，值只有一个家。
  assert.match(metrics, /export const IMAGE_BUBBLE_HEIGHT = 288;/);
  assert.match(metrics, /export const IMAGE_PLACEHOLDER_HEIGHT = 128;/);
  assert.match(est, /import\s*\{[^}]*IMAGE_BUBBLE_HEIGHT[^}]*\}\s*from "@\/utils\/previewMetrics"/);
  console.log(`· N22 真实树分母：图片盒 ${attrs} 个 class 属性 / 0 处高度工具类；估算端无本地副本`);
});

// ---------------- ㉞b 合并转发卡片的定高是一个数还是两个数（2026-10-24 拍板：常量不动、补判据） ----------------

const MERGE_CARD_OK = `<template><button class="relative flex h-24 w-60 flex-col px-3 py-2">卡片</button></template>`;
const MERGE_EST_OK = `const MERGE_CARD = 96;\nexport function estimate(k: string) {\n  switch (k) {\n    case "merge":\n      return MERGE_CARD;\n    default:\n      return 0;\n  }\n}`;

test("㉞b 合规写法静默；三格各自的坏形状都要红", () => {
  assert.deepEqual(checkMergeCardHeightCoupling(MERGE_CARD_OK, MERGE_EST_OK), [], "h-24(=96) 与 MERGE_CARD=96 同源");

  const noFixed = MERGE_CARD_OK.replace("h-24", "min-h-0");
  assert.equal(checkMergeCardHeightCoupling(noFixed, MERGE_EST_OK).length, 1, "① 摘掉定高 ⇒ 红");

  const drifted = MERGE_CARD_OK.replace("h-24", "h-28");
  const driftIssues = checkMergeCardHeightCoupling(drifted, MERGE_EST_OK);
  assert.equal(driftIssues.length, 1, "② h-28(=112) 与 96 不是同一个数 ⇒ 红");
  assert.match(driftIssues[0].message, /112px/, "提示里要报出两边各是多少，别让人回去换算");

  const inline = MERGE_EST_OK.replace("return MERGE_CARD;", "return 96;");
  const inlineIssues = checkMergeCardHeightCoupling(MERGE_CARD_OK, inline);
  assert.equal(inlineIssues.length, 1, "③ 分支改写回内联 96（值还对、来源已散）⇒ 红");
  assert.match(inlineIssues[0].message, /return MERGE_CARD/);

  // 常量被改名/删掉 ⇒ 不许静默跳过（"读不到"本身就是这条判据要报的事）。
  assert.equal(checkMergeCardHeightCoupling(MERGE_CARD_OK, "export const X = 1;").length, 1,
    "读不到 MERGE_CARD 要红，不能当没有这一格");
});

test("㉞b 真实树：MergeCard 与 messageHeight 现在这一份必须合规，且常量仍是 96", () => {
  const root = join(import.meta.dirname, "..");
  const card = readFileSync(join(root, "components/message/MergeCard.vue"), "utf8");
  const est = readFileSync(join(root, "utils/messageHeight.ts"), "utf8");
  assert.deepEqual(checkMergeCardHeightCoupling(card, est), []);
  // 96 这个数本身由这里钉住（用户要求：不改常量）。要动它得连着虚拟列表测量一起改。
  assert.match(est, /const MERGE_CARD = 96;/, "MERGE_CARD 现值必须是 96");
  assert.match(card, /class="relative flex h-24 /, "渲染端仍是 h-24");
});

// ---------------- ㉟ 视图层不许裸写平台/输入方式探测（roadmap N11） ----------------

test("㉟ 正向：组件里裸写 matchMedia / UA 类 API 必须逐条报", () => {
  const bad = `<script setup lang="ts">
const a = window.matchMedia("(hover: hover)").matches;
const b = navigator.userAgent.includes("Macintosh");
const c = navigator.maxTouchPoints > 0;
</script>
<template><div /></template>`;
  const issues = findRawPlatformCheckInViewLayer(bad);
  assert.equal(issues.length, 3, `三处各报一条，现数 ${issues.length}`);
  assert.ok(issues.every((i) => i.line > 0), "每条都要带行号");
  assert.match(issues.map((i) => i.message).join("\n"), /utils\/platform/);
});

test("㉟ 反面：不是平台判定的 API、注释里的提及、逃生阀都不报", () => {
  // clipboard / share 是能力 API，不是"这台是什么平台"—— 扫它们就是造假红
  assert.deepEqual(findRawPlatformCheckInViewLayer(
    '<script>await navigator.clipboard.write(items); await navigator.share(d)</script>'), []);
  // 注释里解释"为什么不用 matchMedia("不能算作用点（㉝/㉜ 同一课）
  assert.deepEqual(findRawPlatformCheckInViewLayer(
    "<script setup>\n// 这里刻意不写 window.matchMedia( —— 走 utils/platform.ts\n</script>"), []);
  assert.deepEqual(findRawPlatformCheckInViewLayer(
    "<!-- platform-check-ok：这份组件确实要在渲染前自己问一次 -->\n<script>const q = window.matchMedia(s)</script>"), []);
});

test("㉟ 真实树：视图层一个裸写都没有，而正门确实在被用（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  // 只管**视图层**那两棵树：utils/stores 里做能力判定正是它该待的地方（那就是 common layer）。
  // 路径先 posix 化再判：Windows 的 collectVueFiles 给反斜杠，"/components/" 永远失配 ⇒ 分母 0。
  const files = collectVueFiles(srcDir)
    .map((f) => f.replaceAll("\\", "/"))
    .filter((f) => f.includes("/components/") || f.includes("/views/"));
  assert.ok(files.length >= 60, `视图层只数到 ${files.length} 份 .vue ⇒ 扫描目录大概错了`);
  const bad: string[] = [];
  let throughTheDoor = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    if (countCommonLayerPlatformImports(src) > 0) throughTheDoor += 1;
    // 消息一起带上：注入档（guard_cases）的 fail-hint 要能在失败输出里匹配到判据自己那句话，
    // 只推 "文件:行号" 会让红变成"定位到了但说不出守的是哪一格"。
    for (const i of findRawPlatformCheckInViewLayer(src)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${i.line} ${i.message.slice(0, 52)}`);
    }
  }
  assert.deepEqual(bad, [], `视图层又出现裸写的平台/能力探测：\n${bad.join("\n")}`);
  // 阳性对照：正门没人走 ⇒ 这条判据的"请走 common layer"就是空话
  assert.ok(throughTheDoor >= 5, `只有 ${throughTheDoor} 份组件走 common layer ⇒ 判据指向的那个家大概没人用，口径要重看`);
  console.log(`· N11 真实树分母：视图层 ${files.length} 份 .vue，${throughTheDoor} 份走 common layer，裸写平台判定 0 处`);
});

// ---------------- ㊱ 桌面弹窗必须让开自绘标题栏（窗口显示安全区） ----------------
//
// 真实缺陷：桌面窗口 `decorations(false)` + **流内**自绘 caption（TitleBar，Win 38px / macOS 28px），
// 而 BaseModal 经 portal 挂到 `<body>` 铺的是 `fixed inset-0` ⇒ 从视口 (0,0) 起算，
// 卡片顶部钻到 caption 底下：标题与右上角 ✕ 一起被压住。这条判据守的就是"外壳那一层要读变量"。

test("㊱ 形状：铺满视口的浮层外壳不读 window-safe-top ⇒ 报出来", () => {
  const buggy = `<template>
  <div class="fixed inset-0 overflow-y-auto">
    <div class="elevated my-auto max-h-[calc(100vh-2rem)]"><slot /></div>
  </div>
</template>`;
  const issues = findFixedOverlayWithoutWindowSafeTop(buggy);
  assert.equal(issues.length, 1, `这种"裸 inset-0 盖顶"必须报 1 条，现数 ${issues.length}`);
  assert.match(issues[0].message, /window-safe-top/);
  assert.ok(issues[0].line > 0, "要带行号");
});

test("㊱ 合规写法不报（分母要含合规形状，否则判据自己空转）", () => {
  const fixed = `<template>
  <div class="fixed inset-x-0 bottom-0 top-[var(--gosslan-window-safe-top)] overflow-y-auto">
    <slot />
  </div>
</template>`;
  assert.deepEqual(findFixedOverlayWithoutWindowSafeTop(fixed), [],
    "拆成 inset-x-0 bottom-0 + top-[var(...)] 这条既有写法要算合规");
});

test("㊱ 反面：注释里的写法、非定位元素、逃生阀 —— 都不许报", () => {
  // ① 注释里写一句 `inset-0` 不算作用点（㉜/㉝/㉟ 同一课：注释能喂饱的判据不是判据）
  assert.deepEqual(findFixedOverlayWithoutWindowSafeTop(
    "<template>\n<!-- 这里刻意不用 fixed inset-0 -->\n<div class=\"flex\">x</div>\n</template>"), []);
  // ② 没定位的普通容器不在分母里
  assert.deepEqual(findFixedOverlayWithoutWindowSafeTop(
    `<template><div class="inset-0"><slot /></div></template>`), []);
  // ③ 逃生阀：确实要铺满的文件（纯遮罩层那种）
  assert.deepEqual(findFixedOverlayWithoutWindowSafeTop(
    `<!-- window-safe-ok -->\n<template><div class="fixed inset-0 bg-[var(--gosslan-overlay)]" /></template>`), []);
});

test("㊱ 真实树：BaseModal 的外壳层确实读了 window-safe-top，且安全区变量在 style.css 里定义完整（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const modal = readFileSync(join(srcDir, "components", "BaseModal.vue"), "utf8");
  // ⚠️ 一律只看 **class 属性**，不许拿整份文件当文本搜 —— 第一版就是这么写坏的：
  // `modal.includes("my-auto")` 被**注释里那句**「卡片形态垂直居中用 `my-auto`」喂饱，
  // 于是把 my-auto 真删掉、改回 items-center，判据照样绿（实测确认）。
  // 注释能喂饱的判据不是判据（㉜/㉝/㉟/㉞ 同一课）。
  // ⚠️ 而且必须同时收 `class="…"` 与 `:class="…"`：卡片形态那个居中行是**三元绑定**
  // （`fullscreen ? … : 'flex min-h-full justify-center p-4'`），只扫静态 class 会漏掉它
  // ⇒ 那一侧取到 undefined，断言在 `elevated` 另一支上静默通过（第二版就是这么又栽一次的）。
  const classes = [...modal.matchAll(/(?<!:)class="([^"]*)"/g)].map((m) => m[1]);
  const boundClasses = [...modal.matchAll(/:class="([^"]*)"/g)].map((m) => m[1]);
  const allClassText = [...classes, ...boundClasses];

  // 分母是"外壳那一层"：BaseModal 的遮罩与滚动层都必须让开（只让一个照样压顶）
  const safeHits = allClassText.filter((c) => /top-\[var\(--gosslan-(?:window-)?safe-top/.test(c)).length;
  assert.ok(safeHits >= 2,
    `BaseModal 的 class 属性里只数到 ${safeHits} 处读 window-safe-top，外壳那两层（遮罩 + 滚动层）都要让开`);

  // 卡片高度也要扣掉安全区，否则矮视口下 max-h 仍按屏幕高算，底部会被挤出可视区
  // 卡片的阴影/材质走 `.surface-modal`（不透明 modal 档），
  // 这里按"卡片材质类"取那一行，判据意图不变（仍要求卡片自己读 safe-top / my-auto）。
  const cardCls = allClassText.find((c) => c.includes("surface-modal"));
  assert.ok(cardCls, "BaseModal 里必须有一个 surface-modal 卡片元素");
  assert.ok(cardCls.includes("max-h-[calc(100vh-var(--gosslan-safe-top)"),
    "卡片 max-h 必须扣掉安全区：`calc(100vh - var(--gosslan-window-safe-top) - 2rem)`");

  // ⚠️ 不许改回 items-center（v4.37.0 教训：内容超高时顶部溢出到滚动容器之外，头部永远被遮挡）
  assert.ok(cardCls.includes("my-auto"),
    "卡片 class 里必须保留 my-auto —— 改回 items-center 会让超高内容的顶部溢出到滚动区之外");
  // 居中行那一支（卡片形态）：它必须只是 `justify-center`，**不许**带 items-center。
  // ⚠️ 这里判的是**垂直**方向（`items-*`）：水平居中本来就是 `justify-center`，
  // 与 `my-auto`（垂直）不是一回事 —— v4.37.0 的教训只针对垂直那半，别把水平的一起动了。
  // 那一行是三元绑定（`fullscreen ? 'flex min-h-full items-stretch justify-center' : 'flex min-h-full justify-center p-4'`），
  // 卡片那一支的判据是"含 min-h-full 且不含 items-stretch"（items-stretch 是整页形态，它铺满是对的）。
  const rowSrc = allClassText.find((c) => c.includes("min-h-full") && c.includes("justify-center"));
  assert.ok(rowSrc,
    "卡片形态的居中行（三元绑定里那一支 `'flex min-h-full justify-center p-4'`）必须在");
  const cardRow = rowSrc.split(":").map((s) => s.trim())
    .find((s) => s.includes("min-h-full") && !s.includes("items-stretch")) ?? rowSrc;
  assert.ok(!/\bitems-center\b/.test(cardRow),
    `卡片形态的居中行不许写成 items-center（v4.37.0 教训：内容高于视口时 flex 垂直居中会让顶部溢出到滚动容器之外）；`
    + `水平居中保持 justify-center 原样即可：${cardRow}`);

  // style.css 侧：两个变量的定义与判据都要在，且移动端必须归 0
  const css = readFileSync(join(srcDir, "style.css"), "utf8");
  assert.match(css, /--gosslan-window-safe-top:\s*0px/,
    "style.css 的 :root 里必须把 --gosslan-window-safe-top 定义成 0px（移动端为 0，这是零回归的根据）");
  // ⚠️ 2026-10-20 这条的键从 `html:not(.is-mobile)` 换成 `html.has-caption`（判据的**意图没变**：
  // 覆盖必须同时接住 macOS 与 Win/Linux，所以 `.platform-mac` 仍不许当键；变的是"什么叫有 caption" ——
  // 布局档会把窄起来的桌面辅助窗算成移动布局，而那类窗照样画 caption，于是让位被读成 0）。
  assert.match(css, /html\.has-caption\s*\{[^}]*--gosslan-window-safe-top:\s*var\(--gosslan-title-h\)/,
    "让位覆盖必须挂在 `html.has-caption`（有 caption 才让位）上；"
    + "不许退回 `html:not(.is-mobile)`（窄桌面辅助窗画着 caption 却被布局档判成没有），"
    + "也不许用 `.platform-mac` 当判据（Windows/Linux 会拿不到）");
  assert.ok(!/\.platform-mac\s*\{[^}]*--gosslan-window-safe-top/.test(css),
    "--gosslan-window-safe-top 又被挂到 .platform-mac 上：Win/Linux 的 caption 会拿不到让位");
  // 2026-11-07（用户补正）：滚动条留白不再走 `--gosslan-scroll-gutter` 宽度补偿，
  // 改为全局 `.scrollbar-both`（`scrollbar-gutter: stable both-edges`）。
  // ⇒ 这条从"变量必须在"翻成"变量必须不在" + "规范类必须在"：两个方向都钉住，
  //    防止有人把宽度补偿 hack 加回来（否则"有/无滚动条"又变成两套数字）。
  assert.ok(!/--gosslan-scroll-gutter\s*:/.test(css),
    "`--gosslan-scroll-gutter` 已废弃：滚动条留白改由 `.scrollbar-both` 的恒定 gutter 承担（SC-01）");
  // 2026-11-20：`.scrollbar-both` 随 gutter 口径一起退役（两侧留白改由 overlay 自然保证）。
  assert.ok(!/\.scrollbar-both\s*\{/.test(css),
    "`.scrollbar-both` 已退役：style.css 不该再有这个类（overlay 滚动条不占位，留 gutter 会让内容窄 8px）");

  // Reka 的 DialogContent 要求每个对话框都有可访问名称（DialogTitle）。整页形态允许不传 title，
  // 所以两条分支各要有一份 sr-only 兜底；删掉任何一份，读屏就只能报一个没有名字的对话框。
  const modalSrc = readFileSync(join(srcDir, "components", "BaseModal.vue"), "utf8");
  assert.match(modalSrc, /<DialogContent\b/, "BaseModal 必须由 Reka 的 DialogContent 承载");
  const fallbacks = [...modalSrc.matchAll(/<DialogTitle\s+v-if="!title"\s+class="sr-only"/g)].length;
  assert.equal(fallbacks, 2,
    "整页形态与卡片形态各需要一份 sr-only DialogTitle 兜底（无 title 时仍要有可访问名称）");
  console.log("· ㊱ 分母：BaseModal 外壳 " + safeHits + " 层读安全区变量 + 卡片 max-h 扣除 + my-auto 居中；"
    + "style.css 两个变量定义齐备");
});

/**
 * ㊱ 真实树扫描：**全 src 一个都不许漏**。
 *
 * ⚠️ 这一条是 2026-10-12 补的，它补的是一个真缺口：`findFixedOverlayWithoutWindowSafeTop`
 * 写出来之后**只跑了夹具、没有跑过真实树**，而夹具全绿完全掩盖了两件事：
 *  ① 分母太宽 —— 第一版把 `absolute inset-0`（行内点击层）与 `aria-hidden` 遮罩、
 *     `cursor-default` 点击捕手全算进来，真实树上报 **7 个文件**，逐格读完**只有 1 个是真的**；
 *  ② 那**唯一真的一个**（`ImageLightbox.vue` 主窗实例没让顶，右上角保存/关闭被 caption 压住）
 *     正是要靠这条扫描才会浮出来的 —— 因为它的夹具用例压根不存在。
 * ⇒ 教训与 ㉜/㉝/㉟ 同一条：**判据写完必须扫真实树**，否则它只是"一套自说自话的夹具"。
 * 分母纪律：`assert.equal(bad.length, 0)` 是结论，同时把**扫描分母**（扫了几份 .vue）
 * 打进日志 —— 分母为 0 时那条绿是假的（路径写错/glob 没匹配到都会这样）。
 */
test("㊱ 真实树：全 src 的 .vue 里没有一处「可见浮层裸 inset-0 盖顶」（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  (function walk(dir: string) {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.name.endsWith(".vue")) files.push(p);
    }
  })(srcDir);

  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findFixedOverlayWithoutWindowSafeTop(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}`);
    }
  }
  // 分母自检：一份都没扫到说明路径/遍历坏了，那种绿不算数（㉜ 同一课）。
  assert.ok(files.length > 50, `只扫到 ${files.length} 份 .vue ⇒ 遍历路径大概错了，这条绿不算数`);
  assert.deepEqual(bad, [],
    `这些可见浮层铺满了视口顶部却没让开自绘 caption（桌面会压住标题与 ✕）：\n  ${bad.join("\n  ")}`);
  console.log(`· ㊱ 真实树分母：扫 ${files.length} 份 .vue，可见浮层盖顶 0 处`);
});

/**
 * ㊲ **BaseModal 的固定页脚必须留在滚动区之外**，且标题栏不许被 flex 压扁。
 *
 * 用户 2026-10-12 两条实测：
 *  ①「中间可滚动的区域应该不包含下面操作按钮那块」—— 调用方原先把操作按钮写在默认插槽
 *    的最后一项，它就跟着内容一起滚：长内容时用户得先滚到底才看得见「完成 / 编辑 / 删除」。
 *     ⇒ BaseModal 加了 `#footer` 插槽，`v-if="$slots.footer"` ⇒ 没传时不渲染任何东西。
 *  ②「窗口大时卡片完整，窗口一缩小头部就被缩上去一些」—— 卡片总高被 `max-h` 夹住时，
 *     flex 会压扁**没写 shrink-0 的那一层**（原标题 div），且表现为从上面被切掉一截。
 *
 * 三个断言分别钉：标题栏 shrink-0、滚动区 `min-h-0 flex-1`（唯一可压缩项）、footer 在滚动区之后。
 * 判据扣的是 class 串本身（不依赖格式化）：footer 的 class 串必须同时含 `mt-4` 与 `shrink-0`，
 * 且它在源码里出现的位置必须在滚动区那一行**之后**（顺序 = DOM 顺序）。
 */
test("㊲ BaseModal：标题栏不塌、页脚不滚走（用户实测两条）", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "components", "BaseModal.vue"), "utf8");

  // ① 标题栏必须 shrink-0（它现在是 `mb-[var(--gosslan-modal-gap)] flex shrink-0 items-start …`；
  //    2026-11-07 起纵向间距统一走 `--gosslan-modal-gap`，不再写死 mb-4 / mb-3 两档）
  const titleCls = /class="([^"]*\bmb-\[var\(--gosslan-modal-gap\)\][^"]*)"/.exec(src)?.[1] ?? "";
  assert.ok(titleCls.includes("shrink-0"),
    `标题栏 class 必须含 shrink-0 —— 否则 max-h 夹住卡片时 flex 会把它压扁，`
    + `表现为「窗口一缩小头部就被缩上去一些」。当前：${titleCls}`);

  // ② 滚动区必须是唯一可压缩项（min-h-0 + flex-1 成对，缺一就可能被下方内容顶出可视区）
  //    ⚠️ 文件里有**两个** overflow-y-auto：外层那个铺满视口的滚动容器（fixed inset-x-0），
  //    和卡片内部真正滚内容的那一层。判据要认准后者 —— 它带 min-h-0 + flex-1。
  // 2026-11-20：滚动区已迁到统一滚动容器 <OverlayScroll>（自己管滚动，不再写 overflow-y-auto）。
  const scroller = /<OverlayScroll\s+class="([^"]*\bmin-h-0 flex-1\b[^"]*)"/.exec(src)?.[1] ?? "";
  assert.ok(scroller.includes("min-h-0") && scroller.includes("flex-1"),
    `滚动区必须写 \`min-h-0 flex-1\`（唯一可压缩项）。当前：${scroller}`);
  // ②b 滚动留白只许走 `.scrollbar-both`（`scrollbar-gutter: stable both-edges`）：
  //    2026-11-07 用户补正「有滚动条 / 没有滚动条应该是一样的宽度」。
  //    旧写法 `pr-[gutter] + -mr-[gutter]` 是给滚动条单开的宽度补偿：滚动条不出现时
  //    那 8px 就变成右侧净空隙，与左侧不对称 —— 现在明确禁止（守卫 SC-01 也扫全站）。
  //    ⚠️ 为什么源码层也要钉：真正"算出来两种状态逐像素相等"的判据在运行时探针
  //    （`--only=scrollstable`，带撤掉就变红的反面对照），而**那一层 CI 不跑**。
  const GUT = "var(--gosslan-scroll-gutter)";
  assert.ok(scroller.includes("gosslan-scroll") || scroller.includes("scrollbar-both"),
    `滚动区必须挂 \`.gosslan-scroll\`/\`.scrollbar-both\`（两侧恒留 gutter + 固定空隙）。当前：${scroller}`);
  assert.ok(
    !scroller.includes(`pr-[${GUT}]`) && !scroller.includes(`-mr-[${GUT}]`),
    `滚动区不许用 pr-[…] / -mr-[…] 补滚动条宽度（两种状态会出现第二套数字）。当前：${scroller}`,
  );

  // ③ footer 插槽：DOM 顺序必须在滚动区之后，且自身 shrink-0（不被上面的内容区挤掉）
  const footerSlot = /<slot\s+name="footer"\s*\/>/.exec(src);
  assert.ok(footerSlot, "BaseModal 必须提供 `#footer` 插槽（v-if=\"$slots.footer\"）");
  const scrollIdx = src.indexOf('overflow-y-auto');
  const footerIdx = footerSlot ? src.indexOf('<slot name="footer"') : -1;
  assert.ok(footerIdx > scrollIdx,
    `#footer 必须在滚动区之后 —— 顺序即 DOM 顺序，写前面就又被内容区顶出去了\n`
    + `  scrollIdx=${scrollIdx} footerIdx=${footerIdx}`);
  // footer 外壳那层也要 shrink-0 + 与标题栏同一个间距 token（2026-11-07：定一档，不再 mt-4/mb-3 混用）
  const footerWrap = /v-if="\$slots\.footer"[\s\S]{0,400}?class="([^"]*)"/.exec(src)?.[1] ?? "";
  assert.ok(footerWrap.includes("shrink-0"),
    `footer 外壳必须 shrink-0（否则滚动区会把按钮区挤没）。当前：${footerWrap}`);
  assert.ok(footerWrap.includes("mt-[var(--gosslan-modal-gap)]"),
    `footer 外壳必须与标题栏用同一个 --gosslan-modal-gap（间距定一档）。当前：${footerWrap}`);
  // 页脚绝不能自己变成滚动容器（否则它又跟着内容滚了）
  assert.ok(!footerWrap.includes("overflow-"),
    `footer 外壳不许带滚动（它就得钉在卡片底部）。当前：${footerWrap}`);

  console.log("· ㊲ 分母：BaseModal 标题栏 shrink-0 + 滚动区 min-h-0/flex-1 + #footer 在其后且 shrink-0/mt-4");
});

/**
 * ㊲ **群任务卡片：点图片周围那一圈必须展开任务面板**（三个命中区互不重叠）。
 *
 * 用户 2026-10-12 实测：「点图片能展示大图（正常），但点图片周围区域应该展开任务列表，
 * 当前没反应」。根因：图片带容器上挂着 `@click.stop`，一 stop 就把整条图片带
 * （缩略图之间的空隙、右侧留白、`px-3` 内边距）全部挡在命中区①之外。
 *
 * 正确形状（这条守卫钉的就是它，**两半都在**）：
 *  - 图片带容器：**只有 keydown 带 `.stop`**（Enter/Space 两键都要），click 放行；
 *  - 缩略图自己拦：`TodoImageThumb.open()` 在可点那一支调 `e.stopPropagation()` ⇒
 *    点图片只开预览。⚠️ 容器一放行 click，这一半就是**必需**的：卡片主体本身也是
 *    `role=button` 并挂着 `@click="openPanel"`，缩略图再不拦，点图片就变成
 *    「预览和面板一起开」（2026-10-13 实测：探针那条"点卡片图片只开预览"当场红）。
 *  - 命中区①卡片主体 `@click="openPanel"`、命中区②底部按钮 `@click="emit('open', todoId)"`。
 *
 * ⚠️ 为什么 keydown 还要 stop：缩略图的键盘处理不合成 click（走不到主体的 keydown），
 * 容器若放行 keydown，在缩略图上按回车就变成「又开预览又开面板」。
 * 别看到 `@keydown.enter.stop` 就顺手给容器补一个 `@click.stop`。
 */
test("㊲ 群任务卡片：图片带容器不许 stop 冒泡（点图片周围要能展开面板）", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "components", "TodoCardBubble.vue"), "utf8");

  // 图片带容器：keydown 两键都要 stop，click 一行都不许有
  const imgRow = /v-if="cardImages\.length"[\s\S]{0,300}?@keydown\.enter\.stop\s+@keydown\.space\.stop/.exec(src);
  assert.ok(imgRow, "图片带容器必须保留 Enter/Space 两个 keydown.stop（否则缩略图上按回车会又开预览又开面板）");
  // 容器那一整条元素（从 <div 到闭合 >）里不许出现任何 @click 绑定。
  // ⚠️ 判据必须覆盖**整个元素**、不能只看到 keydown 之前 —— 第一版就是只查 keydown 之前的
  // 切片，结果"把 @click.stop 补在 keydown 后面"这个变异大摇大摆放行了（自证时抓到，此处修）。
  const divOpen = src.indexOf("<div", src.indexOf('v-if="cardImages.length"') - 200);
  const divEnd = src.indexOf(">", src.indexOf('v-if="cardImages.length"'));
  const containerTag = src.slice(divOpen, divEnd);
  assert.ok(!/@click/.test(containerTag),
    `图片带容器不许再挂 @click.stop —— 一 stop，点图片周围（空隙/内边距/右侧留白）`
    + `就再也不会展开面板。容器标签：\n${containerTag}`);
  // 缩略图必须带 clickable（默认 false，漏给 = 图渲染了但点不动，编译/类型/单测全绿）
  assert.ok(/<TodoImageThumb[\s\S]{0,200}?\bclickable\b/.test(src),
    "TodoImageThumb 必须显式给 clickable —— 该 prop 默认 false，漏了表现为「图在、点不动」");

  // ⚠️ 成对的另一半（容器放行 click 之后才成立的那一条）：必须由**缩略图自己**拦住这次交互。
  //   漏了它，点图片就同时触发卡片主体（它也挂着 @click="openPanel"）⇒ 预览和面板一起开，
  //   而"图片周围要能展开面板"这条需求本身没变 —— 所以两半必须同时钉，缺一半就是另一回事坏了。
  //   判据读**去掉注释**的那一份并按花括号切出函数体：注释里写着 stopPropagation 不算数，
  //   定长窗口还可能跨进邻规则（本仓在形状守卫上栽过的两种假绿）。
  const thumbSrc = readFileSync(join(import.meta.dirname, "..", "components", "TodoImageThumb.vue"), "utf8");
  const thumbCode = thumbSrc
    .replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "))
    .replace(/^[ \t]*\/\/.*$/gm, (m) => m.replace(/[^\n]/g, " "));
  const openBody = /function open\(e: Event\) \{([\s\S]*?)\n\}/.exec(thumbCode)?.[1] ?? "";
  const stopIdx = openBody.indexOf("e.stopPropagation();");
  const emitIdx = openBody.indexOf('emit("open");');
  assert.ok(openBody.length > 0, "找不到 TodoImageThumb.open 的函数体 —— 形状变了，这条判据得同步改");
  assert.ok(
    openBody.includes("if (!props.clickable) return;"),
    "TodoImageThumb.open 必须先判 clickable：不可点的缩略图没消费这次交互，不该吞掉冒泡",
  );
  assert.ok(
    stopIdx >= 0 && emitIdx > stopIdx,
    "TodoImageThumb.open 必须在 emit open **之前**调 e.stopPropagation() —— " +
      "容器已放行 click，这里再不拦，点图片就会「又开预览又开面板」",
  );

  // 三个命中区的接线必须在（主体→open-panel / 底部→open(todoId) / 图→preview）
  assert.ok(/@click="openPanel"/.test(src), "命中区①（卡片主体）必须接 openPanel");
  assert.ok(/@click="emit\('open', todoId\)"/.test(src), "命中区②（底部操作条）必须 emit open(todoId)");
  assert.ok(/@open="openCardImage\(i\)"/.test(src), "命中区③（缩略图）必须接 openCardImage");
  // openPanel 必须放过真链接（描述里的 <a> 不能顺手把面板弹出来）
  assert.ok(/function openPanel\(e: MouseEvent\) \{[\s\S]{0,200}?closest\("a"\)/.test(src),
    "openPanel 必须跳过 closest(\"a\") —— 点描述里的链接只该打开外部，不该弹面板");

  console.log("· ㊲ 分母：TodoCardBubble 图片带容器 keydown.stop×2 + click 放行 + clickable + 三命中区接线 + openPanel 放过 <a；缩略图自己 stopPropagation（先判 clickable、拦在 emit 之前）");
});


/**
 * ㊳ **任务卡片可见图片数：一个常量、两个消费点**（用户 2026-10-12：图片超过 4 张应显示「查看更多」）。
 *
 * 为什么这条值得由机器盯：这个数同时决定「卡片画几张」与「估算端按几行算高」，
 * 而两处失步都不报错、构建也过 —— 界面只是开始遮挡（本仓顶部契约明写的已发生事故类型）。
 * 所以常量住在 `utils/todos.ts`，这条守卫只认一种写法：模板引用 `visibleTodoImages()` 的结果，
 * 估算端引用 `TODO_CARD_IMAGE_VISIBLE`。
 *
 * ⚠️ 自证纪律：三个变异（改上限两边只改一边、模板裸写 `slice(0,4)`、删「查看更多」按钮）
 * 逐一验证过都能精确变红，源码随后还原并 diff 校验。
 */
test("㊳ 任务卡片：可见图片数一个家，估算端同行高（否则虚拟列表遮挡）", () => {
  const bubble = readFileSync(join(import.meta.dirname, "..", "components", "TodoCardBubble.vue"), "utf8");
  const estimator = readFileSync(join(import.meta.dirname, "messageHeight.ts"), "utf8");

  const issues = checkTodoCardImageLimit(bubble, estimator);
  assert.equal(issues.length, 0, issues.map((i) => `L${i.line}: ${i.message}`).join("\n"));

  // 阳性对照：共享常量与被引函数必须真的存在于 todos.ts（否则上面 0 条是"尺子没有分母"）
  const todos = readFileSync(join(import.meta.dirname, "todos.ts"), "utf8");
  assert.ok(/export const TODO_CARD_IMAGE_VISIBLE = \d+/.test(todos),
    "todos.ts 必须定义 TODO_CARD_IMAGE_VISIBLE（这条守卫的正门）");
  assert.ok(/export function visibleTodoImages</.test(todos),
    "todos.ts 必须定义 visibleTodoImages（卡片与估算端唯一入口）");
  assert.ok(/\bfrom "@\/utils\/todos"/.test(bubble),
    "TodoCardBubble 必须从 @/utils/todos 引（组件侧引用点）");

  // 上限值本身就是被钉住的那一个数（用户原话"超过 4 张"）
  const visible = Number(/TODO_CARD_IMAGE_VISIBLE = (\d+)/.exec(todos)?.[1]);
  assert.equal(visible, 4, `可见图片数必须是 4（用户 2026-10-12 原话"超过 4 张"）。当前：${visible}`);

  console.log("· ㊳ 分母：TodoCardBubble 走 visibleTodoImages + 「查看更多」emit open(todoId) + i18n key + 相册不截断；messageHeight 引 TODO_CARD_IMAGE_VISIBLE");
});

// ---------------- ㊴ 字面圆角必须走 token ----------------

test("㊴ 字面圆角 → 报；token / full / none / 注释 → 放行（夹具）", () => {
  const buggy = `<template><div class="rounded-lg p-2"></div><button class="rounded-[6px]"></button></template>`;
  const issues = findLiteralRadiusClasses(buggy);
  assert.equal(issues.length, 2, issues.map((i) => i.message).join("\n"));
  assert.equal(issues[0].line, 1, "应定位到那一行");

  const ok = `<template><div class="rounded-[var(--gosslan-radius-md)]"></div><span class="rounded-full"></span><em class="rounded-none"></em></template>`;
  assert.deepEqual(findLiteralRadiusClasses(ok), []);

  // 派生 token 带数字（同心圆角按「外圆角 − 内距」算出的 4px/10px），仍属于 token 而非字面值
  // （2026-11-07 首跑真实假阳性：`[a-z-]+` 会把 `--gosslan-radius-orb-mark-44` 判成字面量）。
  const numbered = `<template><img class="rounded-[var(--gosslan-radius-orb-mark-44)]"><em class="rounded-[var(--gosslan-radius-orb-mark-56)]"></template>`;
  assert.deepEqual(findLiteralRadiusClasses(numbered), [], "带数字的 --gosslan-* token 必须放行");

  // 规范明确保留的三个语义别名不能被当成字面值（2026-10-18 首跑真实假阳性）
  const aliases = `<template><div class="rounded-[var(--gosslan-avatar-radius)]"></div><div class="rounded-[var(--gosslan-item-radius)]"></div><div class="rounded-[var(--gosslan-bubble-radius)]"></div></template>`;
  assert.deepEqual(findLiteralRadiusClasses(aliases), []);

  const commented = `<template><!-- <div class="rounded-lg"> --><div class="rounded-[var(--gosslan-radius-sm)]"></div></template>`;
  assert.deepEqual(findLiteralRadiusClasses(commented), []);
});

test("㊴ 真实树：全 src 的 .vue 没有字面圆角（分母现算）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 50, `只扫到 ${files.length} 份 .vue ⇒ 遍历路径大概错了，这条绿不算数`);
  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findLiteralRadiusClasses(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下位置写了字面圆角：\n${bad.join("\n")}`);
  console.log(`· ㊴ 分母：扫 ${files.length} 份 .vue，字面圆角 0 处`);
});

// ---------------- ㊵ 图标只有一个出口：Icon.vue（M-4/M-5） ----------------

const REGISTRY_PATH = join(import.meta.dirname, "..", "components", "ui", "iconRegistry.ts");

/** 分母从登记表自己现解析（`"kebab": Component` 行），不手抄名单。 */
const ICON_KEYS = new Set(
  [...readFileSync(REGISTRY_PATH, "utf8").matchAll(/^\s*"([a-z0-9-]+)":\s*\w+,$/gm)].map((m) => m[1]),
);
// 非空转下限：登记表一旦解析失败（键行格式漂了），"全库 0 处未知键"会假绿。
assert.ok(ICON_KEYS.size >= 100, `只从 iconRegistry.ts 解析出 ${ICON_KEYS.size} 个键 ⇒ 分母塌了`);

test("㊵ 直连 lucide → 报；走 Icon.vue → 放行（夹具）", () => {
  const single = `<script setup lang="ts">\nimport { Loader2, X } from "lucide-vue-next";\n</script>`;
  assert.equal(findDirectLucideImports(single).length, 1);

  // 旧正则的坑：跨行具名 import 也要命中（否则改个换行就漏报）。
  const multi = `<script setup lang="ts">\nimport {\n  BellRing,\n  Copy,\n} from "lucide-vue-next";\n</script>`;
  assert.equal(findDirectLucideImports(multi).length, 1);

  const def = `<script setup lang="ts">\nimport Copy from "lucide-vue-next";\n</script>`;
  assert.equal(findDirectLucideImports(def).length, 1);

  const ok = `<script setup lang="ts">\nimport Icon from "@/components/ui/Icon.vue";\n</script>`;
  assert.deepEqual(findDirectLucideImports(ok), []);

  // 反例自证：注释里提到 lucide 不算 import（别把文档说明判红）。
  const commentOnly = `<script setup lang="ts">\n// 造型来自 lucide-vue-next，登记在 iconRegistry.ts\n</script>`;
  assert.deepEqual(findDirectLucideImports(commentOnly), []);
});

test("㊵ 真实树：除 iconRegistry.ts 外零直连 lucide", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  (function walk(dir: string) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (
        (entry.name.endsWith(".vue") || entry.name.endsWith(".ts")) &&
        !entry.name.endsWith(".test.ts") &&
        // 唯一允许直连 lucide 的物理入口。
        full !== REGISTRY_PATH
      ) {
        files.push(full);
      }
    }
  })(srcDir);
  assert.ok(files.length > 100, `只扫到 ${files.length} 份源码 ⇒ 遍历路径大概错了，这条绿不算数`);

  const bad: string[] = [];
  for (const f of files) {
    for (const issue of findDirectLucideImports(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下位置仍直连 lucide：\n${bad.join("\n")}`);

  // 阳性对照：登记表必须真的还是唯一入口（它自己不 import lucide，这条就失去意义）。
  assert.match(readFileSync(REGISTRY_PATH, "utf8"), /from "lucide-vue-next"/);
  // 旧 barrel 必须已经删除（留着就是第二条并行出口）。
  assert.equal(existsSync(join(srcDir, "components", "ui", "icons.ts")), false, "ui/icons.ts 应已删除");

  console.log(`· ㊵ 分母：扫 ${files.length} 份源码，直连 lucide 0 处；登记键 ${ICON_KEYS.size} 个`);
});

test("㊵ 模板里字面量 Icon 名必须登记过（夹具 + 真实树）", () => {
  const ok = `<Icon name="check" /><Icon :name="pinned ? 'pin' : 'pin-off'" />`;
  assert.deepEqual(findUnknownIconNames(ok, ICON_KEYS), []);

  // 反例：键打错一个字母 → 静默空 svg，必须报。
  const typo = `<Icon name="check-circle-2" />`;
  assert.equal(findUnknownIconNames(typo, ICON_KEYS).length, 1);

  const srcDir = join(import.meta.dirname, "..");
  const vueFiles: string[] = [];
  (function walk(dir: string) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith(".vue")) vueFiles.push(full);
    }
  })(srcDir);
  assert.ok(vueFiles.length > 100, `只扫到 ${vueFiles.length} 份 .vue ⇒ 分母塌了`);

  const bad: string[] = [];
  for (const f of vueFiles) {
    for (const issue of findUnknownIconNames(readFileSync(f, "utf8"), ICON_KEYS)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下 Icon 名不在登记表里：\n${bad.join("\n")}`);
});

test("M-5：Icon.vue 不再有 size prop / 按 size 算描边的分支", () => {
  const iconVue = readFileSync(join(import.meta.dirname, "..", "components", "ui", "Icon.vue"), "utf8");
  assert.deepEqual(findIconSizeDrift(iconVue), [], "Icon.vue 又长回了并行尺寸机制");

  // 反例自证：把 prop 与描边分支写回去必须红（否则这条判据只是读空气）。
  const revived = iconVue.replace(
    "const props = withDefaults(",
    "const props = withDefaults(",
  ).replace(
    "{ label: \"\" },",
    "{ label: \"\", size: 20 },",
  ).replace(
    "const icon = computed(() => ICON_COMPONENTS[props.name]);",
    "const icon = computed(() => ICON_COMPONENTS[props.name]);\nconst strokeWidth = props.size === 16 ? 1.8 : 2;",
  );
  const issues = findIconSizeDrift(revived);
  assert.equal(issues.length, 2, "size prop 与 strokeWidth 分支各该报一次");
});

// ---------------- 取消键只走 SecondaryBtn（2026-10-28 动作按钮收口） ----------------

test("取消键：手写 → 报；SecondaryBtn / 整宽行 → 放行（夹具）", () => {
  const buggy = `<template><button class="rounded-[var(--gosslan-radius-md)] px-4 py-1.5 text-sm">{{ t("common.cancel") }}</button></template>`;
  assert.equal(findHandWrittenCancelButtons(buggy).length, 1, "手写取消键必须被抓到");

  const ok = `<template><SecondaryBtn>{{ t("common.cancel") }}</SecondaryBtn></template>`;
  assert.deepEqual(findHandWrittenCancelButtons(ok), [], "组件用法不该被当成手写");

  const sheet = `<template><button class="w-full px-4 py-3">{{ t("common.cancel") }}</button></template>`;
  assert.deepEqual(findHandWrittenCancelButtons(sheet), [], "ActionSheet 的整宽行不是对话框动作键");

  const other = `<template><button class="px-3">别的文案</button></template>`;
  assert.deepEqual(findHandWrittenCancelButtons(other), [], "不含取消文案的按钮不归这条管");
});

test("取消键：真实树只剩 SecondaryBtn（分母现算）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 50, `只扫到 ${files.length} 份 .vue ⇒ 遍历路径大概错了，这条绿不算数`);

  const bad: string[] = [];
  for (const f of files) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (rel.startsWith("components/ui/")) continue; // 组件自身与 ActionSheet 的 slot 文案
    for (const issue of findHandWrittenCancelButtons(readFileSync(f, "utf8"))) {
      bad.push(`${rel}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下位置仍在手写取消按钮：\n${bad.join("\n")}`);
  console.log(`· 取消键分母：扫 ${files.length} 份 .vue（排除 components/ui/），手写取消按钮 0 处`);
});

test("危险确认页脚：取消在左、删除在右，按钮组右对齐且间距统一（Apple HIG）", () => {
  const bare = `<template><template #footer><SecondaryBtn>{{ t("common.cancel") }}</SecondaryBtn><DangerBtn>{{ t("common.delete") }}</DangerBtn></template></template>`;
  assert.equal(findDangerFooterLayoutIssues(bare).length, 1, "没有按钮组的裸页脚必须报");

  const reversed = `<template><template #footer><div class="flex justify-end gap-2"><DangerBtn>{{ t("common.delete") }}</DangerBtn><SecondaryBtn>{{ t("common.cancel") }}</SecondaryBtn></div></template></template>`;
  assert.equal(findDangerFooterLayoutIssues(reversed).length, 1, "删除在取消之前必须报");

  const fixed = `<template><template #footer><div class="flex justify-end gap-2"><SecondaryBtn>{{ t("common.cancel") }}</SecondaryBtn><DangerBtn>{{ t("common.delete") }}</DangerBtn></div></template></template>`;
  assert.deepEqual(findDangerFooterLayoutIssues(fixed), [], "Apple 顺序 + 右侧按钮组应放行");

  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  const dangerousFooters: string[] = [];
  const bad: string[] = [];
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    if (src.includes("<DangerBtn") && /<template\s+#footer>/.test(src)) dangerousFooters.push(f);
    for (const issue of findDangerFooterLayoutIssues(src)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.ok(dangerousFooters.length >= 4, `只扫到 ${dangerousFooters.length} 份含危险按钮的页脚 ⇒ 分母不够`);
  assert.deepEqual(bad, [], `以下危险确认页脚不符合 Apple 按钮位置/间距：\n${bad.join("\n")}`);
  console.log(`· 危险确认页脚分母：${dangerousFooters.length} 份含 DangerBtn 的 .vue，布局 0 处违规`);
});

test("共享按钮：flex 居中 + 四档尺寸齐全", () => {
  for (const name of ["PrimaryBtn", "DangerBtn", "SecondaryBtn"]) {
    const src = readFileSync(join(import.meta.dirname, "..", "components", "ui", `${name}.vue`), "utf8");
    assert.deepEqual(sharedButtonChromeIssues(name, src), [], `${name} 的盒模型/尺寸档不齐`);
  }
  // 共享按钮的消费方：ConfirmDialog 的取消键必须是 SecondaryBtn（这条链就是用户报的那一格）
  const dialog = readFileSync(join(import.meta.dirname, "..", "components", "ui", "ConfirmDialog.vue"), "utf8");
  assert.ok(dialog.includes("<SecondaryBtn"), "ConfirmDialog 的取消键必须用 SecondaryBtn");
});

// ---------------- 次要·最弱档（outline）只走 SecondaryBtn（2026-11-05） ----------------

test("outline：旧布尔属性 / 手写最弱档 → 报；variant 用法 → 放行（夹具）", () => {
  const legacyProp = `<template><SecondaryBtn outline>取消</SecondaryBtn></template>`;
  assert.equal(findHandWrittenOutlineButtons(legacyProp).length, 1, "裸 outline 属性必须被抓到");

  const handWritten = `<template><button class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-field)] px-3 py-1.5">取消</button></template>`;
  assert.equal(findHandWrittenOutlineButtons(handWritten).length, 1, "手写描边+弱底色必须被抓到");

  const ok = `<template><SecondaryBtn variant="outline">取消</SecondaryBtn></template>`;
  assert.deepEqual(findHandWrittenOutlineButtons(ok), [], "走组件的 variant 不该被当成手写");

  const inputNotButton = `<template><input class="border border-[var(--gosslan-border)] bg-[var(--gosslan-field)]" /></template>`;
  assert.deepEqual(findHandWrittenOutlineButtons(inputNotButton), [], "输入框的描边+弱底色不归这条管");
});

test("outline：真实树只剩 SecondaryBtn（分母现算）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 50, `只扫到 ${files.length} 份 .vue ⇒ 遍历路径大概错了，这条绿不算数`);

  const bad: string[] = [];
  for (const f of files) {
    if (f.endsWith("components/ui/SecondaryBtn.vue")) continue;
    for (const issue of findHandWrittenOutlineButtons(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下位置仍在手写/旧写法使用 outline 档：\n${bad.join("\n")}`);
  console.log(`· outline 分母：扫 ${files.length} 份 .vue（排除 SecondaryBtn 自身），手写 0 处`);

  // 语义表恒为三种：outline 只是 secondary 的一个变体档，不许另起第四个按钮组件。
  const btn = readFileSync(join(srcDir, "components", "ui", "SecondaryBtn.vue"), "utf8");
  assert.match(btn, /variant\?:\s*"ghost"\s*\|\s*"outline"/, "SecondaryBtn 的 variant 只能是 ghost / outline");
  assert.doesNotMatch(btn, /outline\?:\s*boolean/, "旧布尔属性 outline 必须已移除");
  assert.match(btn, /bg-\[var\(--gosslan-field\)\]/, "最弱档必须有弱底色（用户 2026-11-05 批准的外观变化）");
});

// ---------------- 死代码 .elevated 与「减少透明」复用实底 token ----------------

test(".elevated 不得回归（含反例自证）", () => {
  const cssPath = join(import.meta.dirname, "..", "style.css");
  const css = readFileSync(cssPath, "utf8");
  assert.ok(css.includes(".surface-chrome {"), "style.css 读取失败/路径漂了 ⇒ 这条绿不算数");
  const re = /^\.elevated\s*\{/m;
  assert.equal(re.test(css), false, ".elevated 已无消费方（全仓零引用），删掉后不要再加回来");
  // 反例自证：把规则加回来必须判红，避免这条判据空转。
  assert.equal(re.test(".elevated {\n  box-shadow: var(--gosslan-shadow);\n}"), true);
});

test("减少透明设置已退役：源码与词典都不得保留开关/死键", () => {
  const root = join(import.meta.dirname, "..");
  for (const rel of ["components/settings/AppearanceSection.vue", "stores/useAppStore.ts", "i18n/locales/zh-cn.ts", "i18n/locales/en-us.ts"]) {
    assert.doesNotMatch(readFileSync(join(root, rel), "utf8"), /reducedTransparency|reduced_transparency|settings\.appearance\.ambient|diag\.bg/, rel);
  }
});


// ---------------- ㊶ 实底危险按钮只走 DangerBtn ----------------

test("㊶ 手写实底危险按钮 → 报；DangerBtn / 圆形徽标 / hover-only → 放行（夹具）", () => {
  const buggy = `<template><button class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger)] px-4 py-2 text-sm text-white">删</button></template>`;
  assert.equal(findHandWrittenSolidDangerButtons(buggy).length, 1);

  const opacityBug = `<template><button class="bg-[var(--gosslan-danger)] hover:opacity-90">删</button></template>`;
  assert.equal(findHandWrittenSolidDangerButtons(opacityBug).length, 1, "hover:opacity-90 的旧写法也必须被抓到");

  const ok = `<template><DangerBtn size="large">删</DangerBtn><button class="rounded-full bg-[var(--gosslan-danger)] h-4 w-4">x</button><button class="hover:bg-[var(--gosslan-danger)]">x</button></template>`;
  assert.deepEqual(findHandWrittenSolidDangerButtons(ok), []);
});

test("㊶ 真实树：实底危险按钮只剩 DangerBtn（分母现算）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 50, `只扫到 ${files.length} 份 .vue ⇒ 遍历路径大概错了，这条绿不算数`);

  const bad: string[] = [];
  for (const f of files) {
    if (f.replaceAll("\\", "/").endsWith("components/ui/DangerBtn.vue")) continue;
    for (const issue of findHandWrittenSolidDangerButtons(readFileSync(f, "utf8"))) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  assert.deepEqual(bad, [], `以下位置仍在手写实底危险按钮：\n${bad.join("\n")}`);
  console.log(`· ㊶ 分母：扫 ${files.length} 份 .vue（排除 DangerBtn 自身），手写实底危险按钮 0 处`);
});

test("通讯录点击好友必须打开资料页（不是直达会话）；搜索下拉群成员进入所属群聊", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "ConversationList.vue"),
    "utf8",
  );
  const openBody = /function openFriend\(f: Friend\) \{([\s\S]*?)\n\}/.exec(src)?.[1] ?? "";
  assert.ok(openBody.length > 0, "找不到 openFriend 的函数体 ⇒ 这条判据失去分母");
  assert.match(openBody, /emit\("open-friend", f\)/, "通讯录点击好友必须打开资料页");
  assert.doesNotMatch(
    openBody,
    /openConversation|pushRoute/,
    "通讯录点击好友又直接开会话了（用户要求先展示用户详情）",
  );
  const chatBody = /function startChatWithFriend\(\) \{([\s\S]*?)\n\}/.exec(src)?.[1] ?? "";
  assert.ok(chatBody.length > 0, "找不到 startChatWithFriend 的函数体 ⇒ 这条判据失去分母");
  assert.match(chatBody, /openConversation\(f\.device_id\)/, "右键「发起聊天」没开会话");
  const hitBody = /function openContactHit\(idx\?: number\) \{([\s\S]*?)\n\}/.exec(src)?.[1] ?? "";
  assert.ok(hitBody.length > 0, "找不到 openContactHit 的函数体 ⇒ 这条判据失去分母");
  // 群成员行带着所属群副标题 ⇒ 点它进入那个群聊（2026-12-17 用户：搜人点开发群那行没进群）。
  assert.match(hitBody, /if \(hit\.kind === "member" && hit\.convId\)/, "群成员命中必须先按行语义分流到群聊");
  assert.match(
    hitBody,
    /emit\("open-chat", \{ convId: hit\.convId, msgId: "", fromContacts: true \}\)/,
    "群成员命中要发 open-chat 进入所属群聊（fromContacts 保留返回通讯录）",
  );
  // 好友/自己仍是资料页（与通讯录列表点击一致）。
  assert.match(hitBody, /emit\("open-friend", friend\)/, "好友命中必须仍打开资料页");
  assert.doesNotMatch(hitBody, /openConversation|pushRoute/, "组件自身不直接开会话/改路由（走父级事件）");
  assert.match(
    src,
    /out\.push\(\{ deviceId: mid, name, sub: g\.name, kind: "member", convId: `group:\$\{g\.id\}` \}\)/,
    "群成员命中必须携带 group:<gid>（没有 convId 就只能落回资料页）",
  );
  // 反例自证：把群成员分流分支摘掉，上面那条 open-chat 判据必须红。
  const noMember = hitBody.replace(/if \(hit\.kind === "member" && hit\.convId\) \{[\s\S]*?return;\n  \}/, "");
  assert.notEqual(noMember, hitBody, "反例锚点没命中：群成员分流分支变了");
  assert.ok(!/emit\("open-chat"/.test(noMember), "摘掉群成员分流后判据仍绿 ⇒ 锚点空转");
  // 父级接线：通讯录进群聊 push（可返回通讯录），搜索/建议才 replace。
  const layoutSrc = readFileSync(
    join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"),
    "utf8",
  );
  assert.match(
    layoutSrc,
    /async function onOpenSearchHit\(payload: \{ convId: string; msgId: string; fromContacts\?: boolean \}\)[\s\S]{0,600}payload\.fromContacts \? pushRoute : replaceRoute/,
    "从通讯录下拉进群聊必须 push 保留返回路径（与搜索弹窗 replace 区分）",
  );
});

test("通讯录空态必须有专属文案与可执行动作（不能复用聊天空态的『发起聊天』）", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(src, /layout\.selectContact/, "通讯录空态没有专属标题");
  assert.match(src, /layout\.contactHint/, "通讯录空态没有专属说明");
  const at = src.indexOf("layout.selectContact");
  assert.ok(at > 0, "专属标题锚点不在 ⇒ 判据失去目标");
  const end = src.indexOf("</template>", at);
  assert.ok(end > at, "通讯录空态分支没有正常闭合");
  const block = src.slice(at, end);
  assert.match(block, /addFriendOpen = true/, "通讯录空态的主按钮必须真的能打开『添加好友』");
  assert.doesNotMatch(block, /navState = 'contacts'/, "通讯录页再把 navState 赋成 contacts 等于点了没反应");
});

test("收藏页 active 必须先于 useBackLayer 声明（immediate watch 在 setup 里同步求值）", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "FavoritePanel.vue"), "utf8");
  const decl = src.indexOf("const active = ref<FavoriteEntry | null>(null)");
  const hook = src.indexOf("useBackLayer(");
  assert.ok(decl > 0 && hook > 0, "锚点缺失：收藏页的 active 声明或 useBackLayer 调用被改名");
  assert.ok(decl < hook,
    "useBackLayer 用 immediate watch 在 setup 里同步读 active；声明在后会在移动端 TDZ 崩溃");
});

test("浮层与导航同帧时：弹窗必须在路由落地之后才关（同 URL 条目会撤销刚推进的页面）", () => {
  // 机制（用户 2026-10-23「点发起聊天应该就是直接进入聊天窗口，而不是关掉」）：
  // 弹窗那层 `useBackLayer` 释放时会 `history.back()` 退掉自己压的**同 URL**条目。
  // Vue 的 watcher 跑在微任务里、早于 vue-router 写历史条目 ⇒ "先关弹窗再跳转"时
  // 那次 back() 排在推送之后执行，把刚进去的聊天页原路退了回来。真浏览器实测：
  // 旧顺序停在 /contacts，新顺序进 /chats/<peer> 且输入框在场；返回键再回 /contacts。
  const rl = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  const sig = "async function openChatFromFriend";
  const at = rl.indexOf(sig);
  const end = rl.indexOf("\n}", at);
  assert.ok(at > 0 && end > at, "锚点缺失：发起聊天的处理函数被改名或没正常闭合");
  const body = rl.slice(at, end);
  const pushAt = body.indexOf("await pushRoute(router, ");
  const closeAt = body.indexOf("addFriendOpen.value = false");
  assert.ok(pushAt > 0, "必须 await 导航（不 await 就是旧顺序）");
  assert.ok(closeAt > 0, "弹窗仍要在这一帧里关掉");
  assert.ok(pushAt < closeAt, "导航必须排在关弹窗之前，否则同 URL 条目会把聊天页退掉");
  assert.match(body, /finally\s*\{[\s\S]{0,120}addFriendOpen\.value = false/,
    "关弹窗必须在 finally 里：导航被守卫挡掉时不许把弹窗卡成永远关不上");
  assert.doesNotMatch(body, /void (?:router\.push|pushRoute)\(/, "退回 fire-and-forget 的 push 就是重新引入这个缺陷");

  // 端口的两条腿也要在：拒绝回退要如实回报，纯逻辑必须按回报决定要不要减计数/预吃 pop
  // （否则用户下一次真按返回键会被静默吞掉）；而且判据要**按层**拿 URL —— 只记最后一次压入
  // 会让"弹窗套弹窗 + 中间导航过"的第二层拿不到判据。
  const hook = readFileSync(
    join(import.meta.dirname, "..", "composables", "useBackLayer.ts"), "utf8");
  assert.match(hook, /back\(layerId: number\): boolean/, "端口必须回报 back() 到底退没退，且知道退的是哪一层");
  assert.match(hook, /pushedHref\.set\(id, location\.href\)/, "压入成功时必须按层记下落点 URL");
  assert.match(hook, /pushedHref\.get\(layerId\)/, "回退时必须按那一层的 URL 判");
  assert.match(hook, /location\.href !== href/, "必须有「压入之后导航过 ⇒ 条目留下」的判据");
  const pure = readFileSync(join(import.meta.dirname, "..", "utils", "backStack.ts"), "utf8");
  assert.match(pure, /if \(port\.back\(id\)\) \{/, "释放必须带着层 id 按端口回报分支");
  assert.doesNotMatch(pure, /pushed--;\s*\n\s*ignoreNextPop = true;\s*\n\s*port\.back\(\);/,
    "不许退回「无条件退条目」的老形状（减计数与预吃 pop 都必须以真的退了为前提）");
});

/**
 * 聊天输入框粘贴大段文字必须**一次插入**（用户 2026-10-23：粘进去会卡一下才显示）。
 *
 * 为什么源码这一半也要钉：真正的量具是运行时探针 `--only=pasteframe`（数 input 次数与子元素数），
 * 而那层 CI 不跑 —— 把粘贴退回 `document.execCommand("insertText")` 不报错、不影响构建，
 * 只有人手粘一段长文才会撞上。这里钉的是"退回旧写法必红"的三件事：
 * ① 粘贴走 `insertPastedText`；② 原生 `execCommand("insertText")` 只剩**兜底那一处**
 * （拿不到 caret/range 时才用），不许回到主路径；③ 手动插入不进原生 undo 栈，
 * 所以撤销必须由 `restorePasteUndo` 接上，且回灌要走白名单（不许裸 innerHTML 回灌）。
 */
test("粘贴长文本：一次插入 + 撤销自己接住，不许退回逐行 execCommand", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "chat", "MessageComposer.vue"), "utf8");
  // 计数一律先剥注释：这个文件的说明里就写着 `document.execCommand("insertText")` 这个名字
  // （为什么不用它是本次修复的核心），不剥就会把注释数进"代码里有几处"里，判据永远多两格。
  const code = stripCommentsJs(src);
  const call = "insertPastedText(text.slice(0, room))";
  assert.equal(code.split(call).length - 1, 1, "粘贴主路径必须是 insertPastedText（且只有一处调用）");
  assert.match(src, /if \(!insertPastedText\(text\.slice\(0, room\)\)\) \{/,
    "兜底分支的写法变了 ⇒ 下面那条「只剩一处」的计数失去意义");

  const execAt = (needle: string) => {
    const hits: number[] = [];
    for (let i = code.indexOf(needle); i >= 0; i = code.indexOf(needle, i + 1)) hits.push(i);
    return hits;
  };
  const inserts = execAt('document.execCommand("insertText"');
  assert.equal(inserts.length, 1, "原生 insertText 只允许出现在兜底那一处");
  const head = code.slice(Math.max(0, inserts[0] - 220), inserts[0]);
  assert.ok(head.includes("if (!insertPastedText("),
    "那一处原生 insertText 必须在 insertPastedText 失败的兜底分支里（回到主路径就是重新引入卡顿）");

  const undoCalls = execAt("restorePasteUndo()");
  assert.equal(undoCalls.length, 2, "定义 1 处 + onKeydown 里接住 ⌘/Ctrl+Z 1 处");
  assert.match(src, /pasteUndo = \{ html: before, chars:/,
    "粘贴前必须留快照（手动插入不进原生 undo 栈）");
  assert.match(src, /el\.innerHTML = sanitizeDraftHtml\(snap\.html\)/,
    "撤销回灌必须走那张白名单，不许裸回灌 innerHTML");
});

test("字体默认档不得用空串 option value（Reka SelectItem 不渲染空串）", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "settings", "AppearanceSection.vue"), "utf8");
  const at = src.indexOf("const fonts = [");
  const end = src.indexOf("];", at);
  assert.ok(at > 0 && end > at, "锚点缺失：字体选项表被改名");
  const fonts = src.slice(at, end);
  assert.doesNotMatch(fonts, /value:\s*""/,
    "空串 option value 会被 Reka 吞掉 ⇒ 菜单少掉「系统默认」且触发器空白");
  assert.match(fonts, /value:\s*SYSTEM_FONT/, "默认档必须用非空哨兵");
  assert.match(src, /app\.fontFamily === "" \? SYSTEM_FONT/,
    "存储值到哨兵的映射必须存在（否则默认档匹配不到）");
  assert.match(src, /value === SYSTEM_FONT \? "" : value/,
    "落库前必须把哨兵映射回空串（不许把哨兵写进设置）");
});

// 用户 2026-11-09：「自定义颜色的按钮看不出来，和其他有啥区别；并且其他选择颜色他也跟着变，
// 感觉像 bug」。这条钉三件事，任何一件回退都必须红：
//   ① 预置色固定 6 档（第 7 颗只能来自自定义入口 ⇒ 正是"看不出区别"的形状）；
//   ② 自定义入口有独立标记 + 文字标签（不是第六/第七个圆点）；
//   ③ 取色器的 value 走独立种子 `customPickerValue`，**不许**直接绑当前生效色
//      `app.themeColor`（那会让它跟着预置色一起变）。
// 反例自证：三件各做一次变异，`problems()` 都必须报出对应句子。
test("主题色：自定义入口是独立入口，且不跟随当前生效色（与预置色互斥）", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "settings", "AppearanceSection.vue"), "utf8");
  const problems = (s: string): string[] => {
    const out: string[] = [];
    const presetList = /const presets\s*=\s*\[([^\]]*)\]/.exec(s);
    const presetCount = presetList ? presetList[1].split(",").map((x) => x.trim()).filter(Boolean).length : 0;
    if (presetCount !== 6) out.push(`预置色应为 6 档，实际 ${presetCount}（自定义混进色板就会变成第 7 个圆点）`);
    if (!s.includes("data-custom-color-entry")) out.push("自定义入口缺独立标记 data-custom-color-entry");
    if (!/<span class="custom-color-label">[\s\S]*?<\/span>/.test(s)) out.push("自定义入口缺文字标签（读屏与肉眼都只剩一个圆点）");
    if (!/:aria-pressed="isCustomThemeColor"/.test(s)) out.push("自定义入口缺 aria-pressed 选中语义");
    if (/:value="app\.themeColor"/.test(s)) out.push("自定义取色器绑了当前生效色 ⇒ 会跟随预置色变");
    if (!/:value="customPickerValue"/.test(s)) out.push("自定义取色器没有用独立种子值 customPickerValue");
    return out;
  };
  assert.deepEqual(problems(src), [], "自定义入口回退成了「第 7 个圆点 / 跟随当前色」的形状");

  // 反例 1：取色器改回当前生效色（用户报的 bug 原形）⇒ 必须红
  const follows = src.replace(':value="customPickerValue"', ':value="app.themeColor"');
  assert.notEqual(follows, src, "反例锚点漂了：:value=\"customPickerValue\" 不见了");
  assert.ok(problems(follows).some((p) => p.includes("跟随")), "取色器绑回当前生效色后判据必须报红");

  // 反例 2：去掉独立标记与文字 ⇒ 退化成一个没有说明的圆点 ⇒ 必须红
  const asDot = src
    .replace("data-custom-color-entry", "")
    .replace(/<span class="custom-color-label">[\s\S]*?<\/span>/, "");
  assert.ok(
    problems(asDot).some((p) => p.includes("独立标记") || p.includes("文字标签")),
    "去掉独立标记/文字后判据必须报红",
  );

  // 反例 3：把自定义色混进 presets（7 档色板）⇒ 必须红
  const seven = src.replace(
    /const presets\s*=\s*\[[^\]]*\]/,
    'const presets = ["#2f6bff", "#00b578", "#ff6b35", "#8b5cf6", "#e53e3e", "#0ea5e9", "#123456"]',
  );
  assert.notEqual(seven, src, "反例锚点漂了：presets 声明不见了");
  assert.ok(problems(seven).some((p) => p.includes("6 档")), "预置色变 7 档后判据必须报红");
});

test("文件角标只有一处实现：组件里不许裸用 fileExt( 自己拼", () => {
  // 真实缺陷：收藏详情那处 `fileExt(name).toUpperCase()` 既不截断也不兜底，
  // 没有扩展名的文件在那里渲染成空串 + 一个孤零零的「 · 大小」。
  const dir = join(import.meta.dirname, "..", "components");
  const hits: string[] = [];
  (function walk(d: string) {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.name.endsWith(".vue") && readFileSync(p, "utf8").includes("fileExt(")) hits.push(p);
    }
  })(dir);
  assert.equal(
    hits.length,
    0,
    `扩展名角标必须走 utils/fileKind.ts 的 extBadgeLabel（无扩展名兜底、超长截断只有一份）：${hits.join(", ")}`,
  );
});

test("catch 里的错误提示必须走 toastError：不许把 String(e) 直接甩给用户", () => {
  // `app.toast(String(e), "error")` 有两处损失：用户看到 `Error: [object Object]` 这类原始串，
  // 而且**不进日志**（toastError 那半句日志在 composables/useErrorText 的 `{ log: true }`）。GroupTasksBoard 同一文件里
  // 8 处 catch 有 4 处走了这条路 —— 同一条 updateTodo 失败，两种表现。
  const dir = join(import.meta.dirname, "..");
  const hits: string[] = [];
  (function walk(d: string) {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory()) { if (e.name !== "node_modules") walk(p); continue; }
      if (!/\.(vue|ts)$/.test(e.name) || e.name.endsWith(".test.ts")) continue;
      if (readFileSync(p, "utf8").includes("toast(String(e)")) hits.push(p);
    }
  })(dir);
  assert.equal(hits.length, 0, `错误出口必须统一走 app.toastError(e, 前缀)：${hits.join(", ")}`);
});

/**
 * 组件里挂 DOM 监听必须有解绑路径。
 *
 * 真实缺陷形状（`App.vue` 原来那四条就是这一族）：`onMounted` 里写
 * `window.addEventListener("contextmenu", (e) => { … })` —— 处理器是**字面量**，
 * 没有句柄能交给 `removeEventListener`，于是这条监听永远摘不掉；组件重挂一次
 * （HMR、分支切换）就多一份，而每一份闭包绑的是**上一轮**的 state。
 * 这类失败不响亮：界面照常用，只有重复 IPC / 重复回调会偶发冒出来。
 *
 * 两条形状判据，分母现扫、不写死文件名：
 *  ① `.vue` 里不许出现"内联函数当处理器"的注册（结构上就摘不掉）；
 *  ② `.vue` 里手写的 `addEventListener("e", h)` 必须能在同文件配上同 `(事件, 处理器)`
 *     的 `removeEventListener` —— 整文件改用 `useEventListener`（VueUse，按组件作用域
 *     自动解绑）的算合规。
 */
/**
 * 取代关系（§6.72 记档，不是放宽）：这里原来有一条「组件里的 DOM 监听必须有解绑路径
 * （不许内联处理器、手写注册要配对 remove）」，它只扫 `.vue`、只比"有没有同 (事件,处理器) 的 remove"，
 * 分母是一条硬编码 `registered >= 15`。㊽ 在同一根轴上是它的**超集**：
 *  · 扫 `.vue` **和** `.ts`（store / boot / composable 里手写的绑定过去完全没人管）；
 *  · 内联匿名处理器同样点名（= 原来那条"不许内联"），但一次性接线文件走带理由的名单，
 *    名单本身还有"今天必须还在绑定"的正控；
 *  · 多一条 capture 旗标**逐侧**一致（原那条看不见"解绑是空操作"这一形，§6.71 实测）。
 * 原那条被 §6.72 的迁移打到下限（`.vue` 侧手写注册从 14 掉到 10）——**这正是两个量具管同一根轴的下场**：
 * 谁迁移一次就得改两处数字。删掉它、只留 ㊽，分母与反控都在 ㊽ 里各一条。
 */

/**
 * Tauri 订阅的卸载句柄只能交给 `utils/initScope`，不许再手写第三份。
 *
 * 真实缺陷形状（本仓实测存在过）：`onMounted` 里 `unlistenX = await w.onFocusChanged(...)`，
 * `onBeforeUnmount` 里 `unlistenX?.()` —— 拿卸载函数要等一次 IPC 往返，**这段时间里组件已经卸载**
 * 的话，赋值发生在清理之后，那个函数永远没人调用 ⇒ 监听留在窗口上，之后每次事件都跑一份
 * 绑着已丢弃 state 的闭包（`ChatWindow` 的 `boardDropActive` 那一型还会直接改变拖放归属判定）。
 * 这类失败不响亮：界面照常，只有偶发的重复回调/错误的拖放判定会冒出来 ⇒ 值得钉。
 *
 * `initScope.onDispose` 已经把这个竞态解决在一处（拆过之后的注册就地执行），
 * 所以这里只拦"又手写一份"的两种形状：① 手工卸载句柄；② 手工 `if (disposed) fn()` 迟到守卫。
 * 分母现扫，两条 matcher 各带已知形状做正控。
 *
 * ⚠️ 第 ① 条原来只认 `let unlistenX: (() => void) | null` 一种写法，于是漏掉两类**真存在过**的
 * 兄弟形状（§6.60 实测）：句柄名不叫 `unlisten*`（`let disposeFocusSearch`），以及**一批句柄存成数组**
 * （`let unlistenMenu: UnlistenFn[] | null` + `.then((fns) => (unlistenMenu = fns))` —— 后者正是上面
 * 那段说的"迟到的注册"，只是它迟到的是 4 个句柄）。⇒ 判据按**类型形状**认句柄而不是按变量名认：
 * `let X: UnlistenFn / UnlistenFn[] / Array<UnlistenFn> / (() => void) / (() => void)[]`。
 * 名字前缀是写代码的人随手起的，把判据钉在它上面等于判据只覆盖碰巧起对名字的那几处。
 */
test("㊷ 订阅↔卸载（Tauri listen 与 mitt onAction）必须走 initScope（不许手工句柄、不许手写迟到守卫）", () => {
  const dir = join(import.meta.dirname, "..");
  const files: string[] = [];
  (function walk(d: string) {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.(vue|ts)$/.test(e.name) && !e.name.endsWith(".test.ts")) files.push(p);
    }
  })(dir);
  assert.ok(files.length > 120, `分母应当是全仓生产码，本轮只扫到 ${files.length} 份`);

  // 认两条：① 名字以 dispose/unlisten/cancel/teardown/cleanup 开头 + 句柄类型；
  // ② 类型是 UnlistenFn（Tauri 的卸载函数别名，它自己就说明了一切，不看名字）。
  // ⚠️ 不收「滚动句柄」：`let release: (() => void) | null`（`useBackLayer` 压/退历史条目）、
  //    `let groupTodosUnlisten`（切群时先摘旧再订新，迟到竞态由 `StaleGuard` 裁决）——
  //    那两处是「同一个句柄反复换人」，initScope 管的是「注册一次、拆卸时取消」，家不是同一个。
  const HANDLE =
    /\blet\s+(?:dispose|unlisten|cancel|teardown|cleanup)[A-Za-z0-9_$]*\s*:\s*(?:UnlistenFn|\(\s*\(\s*\)\s*=>\s*void\s*\))(?:\s*\[\s*\])?/
      .source +
    "|" +
    /\blet\s+[A-Za-z0-9_$]+\s*:\s*(?:UnlistenFn\s*(?:\[\s*\])?|Array<\s*UnlistenFn\s*>)/.source;
  const HANDLE_RE = new RegExp(HANDLE);
  const LATE = /\bif\s*\(\s*disposed\s*\)\s*\{?\s*\n?\s*[A-Za-z_$][\w$]*\(\)/;
  // 正控：这四条都是迁移前仓库里真写过的句柄形状，matcher 认不出 ⇒ 下面的"0 处"是空扫
  for (const known of [
    "let unlistenFocus: (() => void) | null = null;",
    "let disposeFocusSearch: (() => void) | null = null;",
    "let unlistenMenu: UnlistenFn[] | null = null;",
    "let disposeAppActions: (() => void)[] = [];",
  ]) {
    assert.ok(HANDLE_RE.test(known), `matcher 认不出手工句柄 ${known} ⇒ 下面的断言没有意义`);
  }
  // 反控：合规写法与「滚动释放句柄」（家不是 initScope）都不许被认成手工句柄
  for (const ok of [
    "const actionScope = createInitScope();",
    "let ready: boolean = false;",
    "let release: (() => void) | null = null;",
    "let groupTodosUnlisten: (() => void) | null = null;",
  ]) {
    assert.ok(!HANDLE_RE.test(ok), `matcher 误判合规/滚动句柄写法：${ok}`);
  }
  assert.ok(
    LATE.test('      if (disposed) fn();'),
    "matcher 认不出手写迟到守卫 ⇒ 下面的断言没有意义",
  );
  assert.ok(
    LATE.test('      if (disposed) {\n        fn();'),
    "matcher 认不出花括号版迟到守卫 ⇒ 下面的断言没有意义",
  );

  const bad: string[] = [];
  let scoped = 0;
  for (const p of files) {
    const src = readFileSync(p, "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/^\s*\/\/.*$/gm, "");
    if (p.endsWith("utils/initScope.ts")) continue;
    const rel = p.replace(dir, "src");
    if (src.includes("createInitScope(")) scoped++;
    if (HANDLE_RE.test(src)) bad.push(`${rel}: 手工卸载句柄`);
    if (LATE.test(src)) bad.push(`${rel}: 手写「拆过了就就地取消」`);
  }
  assert.deepEqual(bad, [], `注册↔卸载这一族只有一个家（utils/initScope）：\n${bad.join("\n")}`);
  assert.ok(scoped >= 8, `反向判据：只有 ${scoped} 份生产文件真在用那个家（实测 10）⇒ 别是"大家压根不订阅"造成的假绿`);
});

// ---------------- ㊸ 时间分割行的阈值与判定只有一个家（§6.63） ----------------

/**
 * 家 = `utils/previewMetrics.ts` 的 `TIME_DIVIDER_GAP` + `shouldShowTimeDivider`。
 *
 * 为什么值得钉：分割行自己占 32px（`messageHeight.TIME_DIVIDER`），所以「这一条前面要不要插
 * 分割行」**同时**决定渲染与估算。两边各写一遍时改一边不红任何测试，坏起来是"相邻消息互相
 * 遮挡"，且只在间隔恰好跨过阈值的那几条消息上出现 —— 最难复现的一型。本轮删掉的正是这种：
 * `useMessageDisplay` 与 `messageHeight` 各有一份 `const TIME_DIVIDER_GAP = 5 * 60 * 1000;`
 * 加一句 `a.ts - b.ts >= TIME_DIVIDER_GAP`。
 *
 * 已知覆盖边界（不许当成全覆盖）：换一个名字再换成别的字面量（`const GAP = 3e5`）这一型
 * 看不见 —— 这条量具量的是「这个名字 + 两个 `.ts` 相减再比阈值」这个形状，不是"值等于 300000"。
 */
const DIVIDER_DECL_RE = /(?:export\s+)?const\s+TIME_DIVIDER_GAP\b/;
const DIVIDER_INLINE_RE = /\b[\w$][\w$.]*\.ts\s*-\s*[\w$][\w$.]*\.ts\s*(?:>=|>)/;

test("㊸ 夹具：别处再声明那个名字、或自己写一遍两个 .ts 相减的比较 → 报；调用那个家 → 放行", () => {
  // 正控：这两条就是本轮删掉的两种真写法，认不出 ⇒ 下面的"0 处"是空扫
  assert.ok(
    DIVIDER_DECL_RE.test("const TIME_DIVIDER_GAP = 5 * 60 * 1000;"),
    "matcher 认不出阈值声明 ⇒ 这条判据不作数",
  );
  assert.ok(
    DIVIDER_INLINE_RE.test("const showDivider = !prev || m.ts - prev.ts >= TIME_DIVIDER_GAP;"),
    "matcher 认不出旧的判定写法 ⇒ 这条判据不作数",
  );
  // 把 >= 写成 > 也属于同一族（差一个边界就是"正好 5 分钟那条要不要插"），换个比较符不许漏
  assert.ok(DIVIDER_INLINE_RE.test("if (message.value.ts - prev.value.ts > GAP) {}"));

  // 反控：合法的相邻形状不许被误伤（本仓真出现过的几种写法）
  for (const ok of [
    "const showDivider = shouldShowTimeDivider(m.ts, prev?.ts);",
    "const ageMs = Date.now() - m.ts;",
    "const gap = a.ts - b.ts;",
    "<!-- 时间分割线（间隔 ≥ 5 分钟）：居中浅灰小字 -->",
  ]) {
    assert.equal(
      DIVIDER_DECL_RE.test(ok) || DIVIDER_INLINE_RE.test(ok),
      false,
      `合法形状被判成违规 ⇒ 量具越界：${ok}`,
    );
  }
});

test("㊸ 真实树：阈值与判定只有 previewMetrics 一个家（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const HOME = "utils/previewMetrics.ts";
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (e.name.endsWith(".vue") || (e.name.endsWith(".ts") && !e.name.endsWith(".test.ts")))
        files.push(full);
    }
  };
  walk(srcDir);
  const bad: string[] = [];
  let importers = 0;
  for (const p of files) {
    const rel = p.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (rel === HOME) continue;
    const code = readFileSync(p, "utf8")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/\/\/[^\n]*/g, "");
    if (DIVIDER_DECL_RE.test(code)) bad.push(`${rel}: 又声明了一份阈值`);
    if (DIVIDER_INLINE_RE.test(code)) bad.push(`${rel}: 自己写了一遍间隔比较`);
    if (code.includes("shouldShowTimeDivider(")) importers++;
  }
  assert.deepEqual(bad, [], `时间分割行的阈值与判定只有一个家（utils/previewMetrics）：\n${bad.join("\n")}`);
  // 反向：那个家必须真被两处消费方用起来，否则"没有第二份"会因为压根没人做这件事而成立
  assert.ok(
    importers >= 2,
    `只有 ${importers} 份生产文件调用 shouldShowTimeDivider（应为渲染端 + 估算端两份）⇒ 这条判据在空扫`,
  );
  const home = readFileSync(join(srcDir, HOME), "utf8");
  // 2026-10-23：连续消息分组需要同一个 5 分钟窗，而 `messageKinds` 必须零 import（真值表用）。
  // 于是**字面量挪到 messageKinds 的 GROUP_GAP_MS**，previewMetrics 只做别名 —— 值仍只有一处；
  // 两头都钉住（少钉一头就会出现"别名指向不存在的常量"或"两个字面量各写一份"）。
  const gapHome = readFileSync(join(srcDir, "utils/messageKinds.ts"), "utf8");
  assert.match(gapHome, /export const GROUP_GAP_MS = 5 \* 60 \* 1000;/);
  assert.match(home, /export const TIME_DIVIDER_GAP = GROUP_GAP_MS;/);
  assert.match(home, /return prevTs == null \|\| ts - prevTs >= TIME_DIVIDER_GAP;/);
  console.log(`· ㊸ 分母：生产文件 ${files.length} 份 / 调用那个家 ${importers} 份 / 违规 0`);
});

// ---------------- ㊹ 组件自造的 objectURL 必须走「入账出口」（§6.66） ----------------

/**
 * 家 = `MergeCardModal.vue` 的 `adoptUrl()`：创建之后**只有这一处**决定"留下还是当场回收"。
 *
 * 为什么要钉：组件里 `URL.createObjectURL` 造出来的 blob URL 只活到这次 `revokeObjectURL`，
 * 而这条链上拿字节要先 `await` 一次 IPC。取消（弹窗关闭 / 组件卸载）如果发生在这次 await
 * 之后，卸载时那轮回收**已经跑完了**，此时再 `push` 进账本就没有任何人会再回收它 ——
 * 一张上限 `IMAGE_PREVIEW_MAX_BYTES`（15 MiB）的图永久留在文档里。本轮 `pull()` 就是这个形状：
 * 它在 await **之前**问了一次 `closed`，await **之后**直接入账；`probe()` 才有复查。
 *
 * 判据的口径与边界（不许当成全覆盖）：
 * · 只判「同一份文件里既有取消标志、又有 `URL.createObjectURL`」这一类 —— utils 那两本
 *   （`filePreview`/`favoritePreview`）的 URL 归 LRU 缓存所有，回收走 `blobLru` 的注入出口，
 *   不属于"组件自造"，硬把它们拽进 `adoptUrl` 反而是假抽象；
 * · 认的是「create 调用被 adopt 包住」这件事，不认"回收有没有真的执行" —— 后者需要跑起来，
 *   已由 §6.65 的 `rowpair` 那类矩形量具证明"文本判据看不到的那一半要单独量"，这条不冒充。
 */
const OBJ_CREATE_RE = /URL\.createObjectURL\(/g;
const OBJ_ADOPT_RE = /adoptUrl\(\s*URL\.createObjectURL\(/g;
const OBJ_CANCEL_RE = /\b(?:let|const)\s+(?:closed|cancelled|canceled|disposed|unmounted)\b/;

/** 把注释剥掉再数（注释里提这个名字是允许的，本仓的说明都要留痕）。 */
function stripCommentsJs(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
}
function countMatches(text: string, re: RegExp): number {
  return (text.match(new RegExp(re.source, re.flags)) || []).length;
}

test("㊹ 夹具：包住 create 放行、裸 create + 有取消标志报、没取消标志的那一族不判", () => {
  const wrapped = [
    // 本轮两处真写法（probe 带第三参、pull 不带）
    "let closed = false;\nconst url = adoptUrl(\n  URL.createObjectURL(new Blob([b])),\n  items.value[i] !== item,\n);",
    "let closed = false;\nconst url = adoptUrl(URL.createObjectURL(new Blob([b])));",
  ];
  for (const src of wrapped) {
    assert.equal(
      countMatches(src, OBJ_CREATE_RE) - countMatches(src, OBJ_ADOPT_RE),
      0,
      `认不出「create 被 adopt 包住」⇒ 下面的"0 处违规"是空扫：${src}`,
    );
  }
  // 正控：本轮删掉的那种裸写法必须被算成违规
  const bare = "let closed = false;\nconst url = URL.createObjectURL(new Blob([b]));\nobjectUrls.push(url);";
  assert.equal(
    OBJ_CANCEL_RE.test(bare) && countMatches(bare, OBJ_CREATE_RE) > countMatches(bare, OBJ_ADOPT_RE),
    true,
    "裸 create + 有取消标志必须算违规 ⇒ 判据在空扫",
  );
  // 反控 1：utils 那一族（URL 归缓存所有、没有取消标志）不该被这条拽进来
  const cacheOwned = "const url = URL.createObjectURL(new Blob([bytes]));\ncache.set(key, url);";
  assert.equal(OBJ_CANCEL_RE.test(cacheOwned), false, "没有取消标志的那一族必须被排除");
  // 反控 2：注释里提一句不该被数成 create 点
  const onlyComment = "// URL.createObjectURL 的回收归 adoptUrl\nlet closed = false;";
  assert.equal(countMatches(stripCommentsJs(onlyComment), OBJ_CREATE_RE), 0, "注释被当成调用点 ⇒ 量具越界");
});

test("㊹ 真实树：组件自造的 objectURL 全部走 adoptUrl，且那个家真会回收（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (e.name.endsWith(".vue") || (e.name.endsWith(".ts") && !e.name.endsWith(".test.ts")))
        files.push(full);
    }
  };
  walk(srcDir);

  const bad: string[] = [];
  let createSites = 0;
  let guardedFiles = 0;
  for (const p of files) {
    const rel = p.slice(srcDir.length + 1).replaceAll("\\", "/");
    const code = stripCommentsJs(readFileSync(p, "utf8"));
    const created = countMatches(code, OBJ_CREATE_RE);
    if (created === 0) continue;
    createSites += created;
    if (!OBJ_CANCEL_RE.test(code)) continue; // 没有取消标志 ⇒ 不属于这一族（utils 那两本就走这条）
    guardedFiles++;
    const adopted = countMatches(code, OBJ_ADOPT_RE);
    if (adopted !== created) {
      bad.push(`${rel}: 造了 ${created} 个 objectURL，只有 ${adopted} 个走 adoptUrl`);
    }
  }
  assert.deepEqual(bad, [], `组件里自造的 objectURL 必须在 await 之后经 adoptUrl 入账（否则卸载后才回来的那条永不回收）：\n${bad.join("\n")}`);
  // 两条下限：分母塌了（改名/删调用点）与"压根没人造 URL"都不许让上面那句成立
  assert.ok(createSites >= 2, `全仓只有 ${createSites} 处 createObjectURL（下限 2）⇒ 这条判据在空扫`);
  assert.ok(guardedFiles >= 1, "没有一份组件同时具备『造 URL』与『取消标志』⇒ 这条判据在空扫");

  // 那个家本身必须真的会回收：三个零件缺一个都不算守住
  const home = stripCommentsJs(readFileSync(join(srcDir, "components/message/MergeCardModal.vue"), "utf8"));
  const adoptBody = home.slice(home.indexOf("function adoptUrl("));
  assert.match(adoptBody.slice(0, 400), /closed/, "adoptUrl 里没问取消标志 ⇒ 家不成立");
  assert.match(adoptBody.slice(0, 400), /releaseUrl\(url\)/, "adoptUrl 里没有当场回收 ⇒ 家不成立");
  assert.match(adoptBody.slice(0, 400), /objectUrls\.push\(url\)/, "adoptUrl 里没有入账 ⇒ 家不成立");
  console.log(
    `· ㊹ 分母：生产文件 ${files.length} 份 / create 点 ${createSites} 处 / 带取消标志的那一族 ${guardedFiles} 份 / 违规 0`,
  );
});

// ---------------- ㊺ 主题令牌：每个 var(--gosslan-*) 消费点都必须找得到定义（§6.68） ----------------

/**
 * 家 = `src/style.css`（两档主题各一份）+ 组件里的内联 `:style` 键 + 运行时 `setProperty`。
 *
 * 为什么值得钉：令牌名写在 class 里（Tailwind 任意值 `text-[var(--gosslan-x)]`），**拼错一个字符
 * 不报任何错** —— CSS 的未知变量在计算值阶段失效，`color` 退回继承值、`background` 退回初值，
 * 于是"次要文字"变成正文色、"悬停有底色"变成点了没反应。本批现扫抓到 **8 处**：
 * `--gosslan-text-3` 5 处（第三档灰**从来没存在过**，这五处一直在继承正文色）、
 * `--gosslan-surface-2` 2 处（`NetworkSection` 两枚按钮的 hover 底色压根没画出来）、
 * `--gosslan-link-ink` 1 处（带兜底 ⇒ 看着正常，但那层间接是死的：兜底值就是它唯一的作用）。
 *
 * 口径（三条都是被实测形状逼出来的）：
 * 1. **带兜底值也算违规**：兜底会把拼错永久藏起来（今天看不出、明天改主题也看不出），
 *    而本仓令牌全在 CSS 里静态定义，"运行时才出现"是唯一合法例外 ⇒ 那种名字进
 *    `DYNAMIC_WRITERS` 白名单，且**白名单里的每个名字必须真有人在消费**（防它变成过期借口）。
 * 2. **定义要认三种形状**：CSS 声明、内联 `:style` 的字符串键（`MessageCodeBubble` 的
 *    `--bubble-bg` 就是这种）、`setProperty("--x", …)`（`color.ts` / `theme-boot.js` 写用户主题色）。
 *    少认一种就把在用的令牌判成没定义 —— 本批第一版只认 CSS 声明时，`--gosslan-msg-size`
 *    与 `--gosslan-primary` 都被误报。
 * 3. **只判 `--gosslan-` 前缀**：`--reka-toast-swipe-move-x` 这类由库在运行时提供，不归我们定义。
 *
 * 已知覆盖边界（不许当成全覆盖）：名字**拼出来**的消费（`var(`--gosslan-${k}`)`）静态扫不到 ⇒
 * 那类只能靠白名单交代；而"定义了却没人消费"这一半**故意不判红**（排版标尺三档是文档里写明
 * 等接线的基建，见 `docs/design-guidelines.md` 那张表），改成"数量只许变小 + 每轮打印名单"。
 */
const TOKEN_RE = {
  use: /var\(\s*(--gosslan-[\w-]+)\s*(,)?/g,
  decl: /--gosslan-[\w-]+\s*:/g,
  inline: /["']--gosslan-[\w-]+["']\s*:/g,
  set: /setProperty\(\s*["'`]--gosslan-[\w-]+["'`]/g,
};
/** 只抠名字本身：`--gosslan-` 后面那段标识符。 */
const TOKEN_NAME = /(--gosslan-[\w-]+)/;

/**
 * 剥注释。不能直接用 `stripCommentsJs`：它按 `//[^\n]*` 砍行注释，会连着把 `url(https://…)`
 * 砍掉（本仓 CSS 里有真实外链）。这里的口径：块注释与 HTML 注释整段去，行注释只在
 * `//` 前面不是 `:` 时才去（`:` 就是 `https://` 的那种形状）。
 */
function stripCommentsForTokens(text: string): string {
  return text
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/(^|[^:\n])\/\/[^\n]*/g, "$1");
}

/** 白名单：只有「名字在运行时拼出来写进 :root」的才许进，且必须写明谁写的。今天为空。 */
const DYNAMIC_WRITERS: { name: string; who: string }[] = [];

function tokensOf(text: string, re: RegExp): string[] {
  const out: string[] = [];
  for (const m of text.matchAll(new RegExp(re.source, re.flags))) {
    const hit = TOKEN_NAME.exec(m[0]);
    if (hit) out.push(hit[1]);
  }
  return out;
}

test("㊺ 夹具：未定义令牌报、三种定义形状都认、非本命名空间不判", () => {
  // 正控 —— 本批真删掉的两种坏形状，认不出 ⇒ 下面"真实树 0 处"是空扫
  assert.deepEqual(tokensOf(`.a{color:var(--gosslan-nope)}`, TOKEN_RE.use), ["--gosslan-nope"]);
  // 嵌套那串会抠出两个名字：外层没定义的与被兜底救场的，都要进消费面
  assert.deepEqual(
    tokensOf(`class="hover:bg-[var(--gosslan-nope,var(--gosslan-hover))]">`, TOKEN_RE.use),
    ["--gosslan-nope", "--gosslan-hover"],
  );
  // 带兜底那条也必须拿到名字（口径 1：兜底不豁免）
  assert.equal(tokensOf(`var( --gosslan-a , 0px )`, TOKEN_RE.use)[0], "--gosslan-a");
  // 三种定义形状各一条
  assert.deepEqual(tokensOf(`  --gosslan-a: 4px;`, TOKEN_RE.decl), ["--gosslan-a"]);
  // 内联那种是本命名空间里的 `MessageCodeBubble` 同款形状（非 `--gosslan-` 前缀的局部名不判，见头部口径 3）
  assert.deepEqual(tokensOf(`:style="{ '--gosslan-tail-bg': tailBg }"`, TOKEN_RE.inline), ["--gosslan-tail-bg"]);
  assert.deepEqual(
    tokensOf(`root.style.setProperty("--gosslan-primary", color)`, TOKEN_RE.set),
    ["--gosslan-primary"],
  );
  // 反控 —— 命名空间外不判（库自己运行时给的），名字拼出来的整串不许当成一个令牌
  assert.deepEqual(tokensOf(`var(--reka-toast-swipe-move-x)`, TOKEN_RE.use), []);
  // 拼出来的名字静态分不出「模板拼接」与「拼错」⇒ 只能靠白名单交代（下面那条真实树判据会红在这里）
  assert.deepEqual(
    tokensOf("var(--gosslan-radius-" + "$" + "{x})", TOKEN_RE.use),
    ["--gosslan-radius-"],
    "认不出拼出来的名字 ⇒ 这类必须进 DYNAMIC_WRITERS，白名单不是给失误留的口子",
  );
  // 反控 —— 剥注释不许砍掉 url(https://…)，也不许让注释里提的令牌名进消费面
  assert.equal(
    stripCommentsForTokens(`background: url(https://x/y.png); // 留着\n`).includes("https://x/y.png"),
    true,
    "行注释剥离把协议地址一起吃掉了 ⇒ 量具越界",
  );
  assert.deepEqual(tokensOf(stripCommentsForTokens(`/* color: var(--gosslan-in-comment) */`), TOKEN_RE.use), []);
});

test("㊺ 真实树：每个 var(--gosslan-*) 消费点都找得到定义（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.(vue|ts|js|css|html)$/.test(e.name)) files.push(full);
    }
  };
  walk(srcDir);

  const defined = new Set<string>(DYNAMIC_WRITERS.map((d) => d.name));
  const used = new Map<string, string[]>();
  let useSites = 0;
  for (const p of files) {
    const rel = p.slice(srcDir.length + 1).replaceAll("\\", "/");
    // 判据自己读自己的白名单/夹具，不算消费面（同 ㉞ 那族的"注释与夹具不许被数成调用点"）
    if (rel === "utils/designGuards.test.ts" || rel === "utils/designGuards.ts") continue;
    const code = stripCommentsForTokens(readFileSync(p, "utf8"));
    for (const t of tokensOf(code, TOKEN_RE.decl)) defined.add(t);
    for (const t of tokensOf(code, TOKEN_RE.inline)) defined.add(t);
    for (const t of tokensOf(code, TOKEN_RE.set)) defined.add(t);
    for (const t of tokensOf(code, TOKEN_RE.use)) {
      useSites++;
      if (!used.has(t)) used.set(t, []);
      if (used.get(t)!.length < 3) used.get(t)!.push(rel);
    }
  }

  const missing = [...used.keys()].filter((t) => !defined.has(t)).sort();
  assert.deepEqual(
    missing,
    [],
    `这些 --gosslan-* 令牌被消费但全仓没有定义（CSS 里拼错一个字符不会报，只会静默退回继承色/初值）：\n`
      + missing.map((t) => `${t} ← ${used.get(t)!.join(", ")}`).join("\n"),
  );
  // 两条下限：消费面塌了（改名/正则失配）与"压根没定义面"都不许让上面那句成立
  assert.ok(useSites >= 400, `全仓只扫到 ${useSites} 个 var(--gosslan-*) 消费点（下限 400）⇒ 量具在空扫`);
  assert.ok(defined.size >= 40, `只认出 ${defined.size} 个令牌定义（下限 40）⇒ 定义面的形状变了，上面那句不作数`);

  // 反向那一半：从"数量上限"改成**逐格点名 + 写理由**（这是收紧，不是放宽：以前第 5、6 个没人读的名字能混过去，
  // 现在不在名单里就红）。剩下这一格是**还没接线的排版阶梯**（265 处内联 `text-[NNpx]` 的目标档）
  // ⇒ 删了就等于把迁移目的地一起删掉。谁接上了就把那格从名单里删掉
  // （2026-10-25：`--gosslan-item-radius` 被 CrashNotice / HangNotice 接上后已按此删掉）。
  // （2026-11-20：callout / footnote / caption 三档被四个窗口级兜底横幅
  //   （Crash / Hang / Recovery / VersionMismatch）与 CodeLangMenu 接上后按此删掉。）
  const TOKEN_UNCONSUMED: Array<{ name: string; why: string }> = [
    { name: "--gosslan-text-title", why: "字号阶梯 style.css:63，等 265 处内联 text-[NNpx] 接线" },
  ];
  const unused = [...defined].filter((t) => !used.has(t) && !DYNAMIC_WRITERS.some((d) => d.name === t)).sort();
  const unlisted = unused.filter((t) => !TOKEN_UNCONSUMED.some((w) => w.name === t));
  assert.deepEqual(
    unlisted,
    [],
    `新增了"定义了却没人消费"的令牌且没登记理由：\n${unlisted.join("\n")}\n⇒ 要么接上它，要么删掉它；别留第三种状态`,
  );
  // 反向钉（与 DYNAMIC_WRITERS 那四条同一口径）：登记的每个名字今天必须仍然没人消费 —— 名单不许变成过期借口
  for (const w of TOKEN_UNCONSUMED) {
    assert.ok(
      unused.includes(w.name),
      `登记的无人消费令牌 ${w.name}（理由：${w.why}）今天已被消费或不存在 ⇒ 把这条从名单里删掉`,
    );
  }
  // 白名单不许变成过期借口：进名单的名字必须真有人在消费
  for (const d of DYNAMIC_WRITERS) {
    assert.ok(used.has(d.name), `白名单里的 ${d.name}（理由：${d.who}）今天没有任何消费点 ⇒ 该删`);
  }
  console.log(
    `· ㊺ 分母：扫 ${files.length} 份 / 消费点 ${useSites} 处 / 定义 ${defined.size} 个 / `
      + `未定义 0 / 无人消费 ${unused.length} 个${unused.length ? "（" + unused.join(" ") + "）" : ""}`,
  );
});

// ---------------- ㊻ 移动端固定底栏的「占位高度」只有一个家（§6.69） ----------------
/**
 * 形状：Tailwind 任意值里的 `pb-[calc(…)]` 就是"给 `fixed bottom-0` 的底栏留位"那一层。
 * 这类占位里的高度**必须来自令牌**，不许再写一个字面长度 —— 同一档高度在两处各抄一份，
 * 改一处就会让另一处的最后一行被底栏压住（`ResponsiveLayout` 2026-09-19 那次是同一个族的
 * 漂移，只是当时漂的是**显示条件**、这一族漂的是**尺寸**）。
 *
 * 口径三条，都是为了不多管，别改回去：
 * 1. **只扫 `pb-[calc(`**。`pb-[max(env(safe-area-inset-bottom),0.5rem)]`（ActionSheet /
 *    FavoritePanel）写的是"安全区下限"，与底栏高度无关，不归这条管。
 * 2. **`env(...)` 本身不算字面量**：它是平台给的量。被判的是"另一个操作数是人抄的固定长度"。
 * 3. **单位不在这一条判**（rem 还是 px 由令牌自己定，`--gosslan-mobile-tabbar-h` 必须 rem
 *    的理由写在 `src/style.css` 的注释里：Android textZoom 下条子跟着根字号变高）。
 *    这条只判"有没有第二个家"，不判"那个家写成什么样"。
 */
const TABBAR_PLACEHOLDER = /pb-\[calc\((.*?)\)\]/g;
const LITERAL_LEN = /(?<![-\w.])\d+(?:\.\d+)?(?:px|rem|em|vh|dvw|dvh)\b/g;
const TOKEN_REF = /var\(\s*--gosslan-[\w-]+/g;

function auditTabbarPlaceholders(text: string): {
  sites: number;
  literals: string[];
  noToken: string[];
  tokenNames: string[];
} {
  const literals: string[] = [];
  const noToken: string[] = [];
  const tokenNames: string[] = [];
  let sites = 0;
  for (const m of text.matchAll(TABBAR_PLACEHOLDER)) {
    sites++;
    const expr = m[1];
    const lit = expr.match(LITERAL_LEN);
    if (lit) literals.push(`${expr} ⇒ 字面长度 ${lit.join(",")}`);
    const toks = expr.match(TOKEN_REF) ?? [];
    if (toks.length === 0) noToken.push(expr);
    for (const t of toks) tokenNames.push(t.replace("var(--", "--").replace(/\s+$/, ""));
  }
  return { sites, literals, noToken, tokenNames };
}

test("㊻ 夹具：字面量占位报、令牌占位不报、max() 那一族根本不扫、多令牌拼接不误伤", () => {
  // 正控 —— 坏形状：尺寸是人抄的（这两条各红各的：一条有字面量、一条连令牌都没有）
  const bad = auditTabbarPlaceholders(
    `<div class="pb-[calc(4rem+env(safe-area-inset-bottom))]"></div>`
      + `<div class="pb-[calc(56px+8px)]"></div>`,
  );
  assert.equal(bad.sites, 2);
  assert.equal(bad.literals.length, 2, JSON.stringify(bad.literals));
  assert.deepEqual(bad.noToken, ["4rem+env(safe-area-inset-bottom)", "56px+8px"]);
  // 反控 1 —— 合规形状不许报
  const good = auditTabbarPlaceholders(
    `<div class="pb-[calc(var(--gosslan-mobile-tabbar-h)+env(safe-area-inset-bottom))]"></div>`,
  );
  assert.deepEqual(good.literals, []);
  assert.deepEqual(good.noToken, []);
  assert.deepEqual(good.tokenNames, ["--gosslan-mobile-tabbar-h"])
  // 反控 2 —— `max(env,字面量)` 是安全区下限，不属于这一族（误扫就会去禁一件正确的事）
  const notMine = auditTabbarPlaceholders(
    `<div class="pb-[max(env(safe-area-inset-bottom),0.75rem)]"></div>`,
  );
  assert.equal(notMine.sites, 0, "max() 那一族不该被当成底栏占位");
  // 反控 3 —— 两个令牌相加（底栏 + 额外呼吸位）是合法写法，不许因"不止一个令牌"误伤
  const multi = auditTabbarPlaceholders(
    `<div class="pb-[calc(var(--gosslan-mobile-tabbar-h)+var(--gosslan-gap-lg))]"></div>`,
  );
  assert.deepEqual(multi.literals, []);
  assert.deepEqual(multi.noToken, []);
  assert.equal(multi.tokenNames.length, 2);
});

test("㊻ 真实树：底栏占位不许多处各抄一份尺寸（分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.vue$/.test(e.name) && !/\.test\.vue$/.test(e.name)) files.push(full);
    }
  };
  walk(srcDir);

  const offenders: string[] = [];
  const tokenUse = new Map<string, number>();
  let sites = 0;
  for (const p of files) {
    const rel = p.slice(srcDir.length + 1).replaceAll("\\", "/");
    // 注释里的示例不许被数成占位点（与 ㊺ 同一口径：先剥注释再判）
    const a = auditTabbarPlaceholders(stripCommentsForTokens(readFileSync(p, "utf8")));
    sites += a.sites;
    for (const s of a.literals) offenders.push(`${rel}: 占位里抄了字面长度 ${s}`);
    for (const s of a.noToken) offenders.push(`${rel}: 占位没读任何 --gosslan-* 令牌 ⇒ ${s}`);
    for (const t of a.tokenNames) tokenUse.set(t, (tokenUse.get(t) ?? 0) + 1);
  }

  assert.deepEqual(offenders, [], `移动端固定底栏的占位高度只有一个家 = 令牌。手写一份就多一个家：\n${offenders.join("\n")}`);
  // 分母下限：今天实测 2 处（ResponsiveLayout 主内容区 + ConversationList 列表）。
  // 数量掉到 1 以下 = 要么改名把这条扫空了，要么有人把占位整段删了 —— 两种都不许静默通过。
  assert.ok(sites >= 2, `全仓只扫到 ${sites} 处 pb-[calc(…) 底栏占位（下限 2）⇒ 量具在空扫`);
  const tabbar = tokenUse.get("--gosslan-mobile-tabbar-h") ?? 0;
  assert.ok(
    tabbar >= 2,
    `--gosslan-mobile-tabbar-h 只被 ${tabbar} 处占位读到（下限 2）⇒ 有一处退回手写字面量了`,
  );
  console.log(`· ㊻ 分母：扫 ${files.length} 份 .vue / 底栏占位 ${sites} 处 / 读到的令牌 ${[...tokenUse.keys()].join(" ")}（各 ${[...tokenUse.values()].join(" ")} 次）`);
});

/**
 * ㊼ 移动端「整屏覆盖壳」的三个形状片段（铺满视口 + 盖住底栏 + 让开顶部安全区）。
 * 这一族唯一的家 = `components/MobilePageFrame.vue`；业务页自己拼一遍就多一个家，
 * 而底栏遮挡与安全区的口径正是从那个家里漂走的东西（收藏页今天就是抄的那一份）。
 * 三段齐全才算壳 —— 只写了 `fixed inset-0` 的普通铺满层（灯箱、遮罩）是另一族，不该被这一条管。
 */
const OVERLAY_SHELL_SHAPES = ["fixed inset-0", "z-[60]", "pt-[var(--gosslan-inset-top)]"];
const OVERLAY_SHELL_HOUSE = "components/MobilePageFrame.vue";
// 已登记的同形抄本（棘轮：只许变小，迁走一格就把名字删掉，别把上限调高）。
// ★ `FavoritePanel.vue` 这格不是"还没来得及迁"，是 §6.75 读过实现之后判的**保留自研**，理由钉在这里免得被当默认豁免：
//   那一格是**同一个元素同时 serve 两支布局**（移动端 overlay / 桌面内嵌右栏）。`MobilePageFrame` 的 `overlay` 是
//   `fixed inset-0` —— 桌面那支用它会被摘出流并盖住左列；`inline` 根类写的是 `flex h-full` 而**没有 `flex-1`**，
//   而这格的父亲（`FavoritePanel.vue:582`，`flex min-h-0 flex-1`）是 flex-**row**，`flex-1` 在那里管的是**宽度**
//   （同文件 `:597` 那句注释自己就写着"flex-1 把 flex-basis 设成 0% 会让 width 失效"）。⇒ 两个 mode 各只盖住一支。
//   只迁移动端那一支也得把这个元素拆成两支 ⇒ 详情正文 L688–L881（194 行 / 8 个处理函数）要么抄第二份、要么抽成
//   新组件（§七.6 禁的那种"为通用性加层级"）；底部留白还差一个量（框架 `.safe-bottom` = `env()`，收藏页 = `max(env(),0.75rem)`
//   ⇒ `env()` 取 0 的端上 12px 会静默变 0）。**别再把它排成"下一批就迁"**；新增同形照旧红。
const OVERLAY_SHELL_COPIES: string[] = ["components/FavoritePanel.vue"];

function hasOverlayShell(text: string): boolean {
  const code = stripCommentsForTokens(text);
  return OVERLAY_SHELL_SHAPES.every((s) => code.includes(s));
}

test("㊼ 形状：三段齐全才算整屏壳；少一段不算、注释里的示例不算", () => {
  assert.equal(
    hasOverlayShell(`<template><div class="fixed inset-0 z-[60] pt-[var(--gosslan-inset-top)]" /></template>`),
    true,
    "三段齐全要认出来（这就是抄本的形状）",
  );
  assert.equal(
    hasOverlayShell(`<template><div class="fixed inset-0 z-[60]" /></template>`),
    false,
    "没让开顶部安全区的普通铺满层是另一族，不该被这一条禁",
  );
  assert.equal(
    hasOverlayShell(`<!-- 抄本示例：<div class="fixed inset-0 z-[60] pt-[var(--gosslan-inset-top)]" /> -->`),
    false,
    "注释里的示例不许被数成抄本",
  );
});

test("㊼ 真实树：整屏覆盖壳只许出自 MobilePageFrame（抄本只许变小，分母现数）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.vue$/.test(e.name) && !/\.test\.vue$/.test(e.name)) files.push(full);
    }
  };
  walk(srcDir);

  const shells: string[] = [];
  for (const p of files) {
    if (hasOverlayShell(readFileSync(p, "utf8"))) shells.push(p.slice(srcDir.length + 1).replaceAll("\\", "/"));
  }

  // 正控：家自己必须被认出来。扫不到 ⇒ 三段形状改了名，下面两句都在空扫。
  assert.ok(
    shells.includes(OVERLAY_SHELL_HOUSE),
    `全仓没认出 ${OVERLAY_SHELL_HOUSE} 的整屏壳 ⇒ 形状签名过期，这条判据已经在空扫`,
  );
  const copies = shells.filter((s) => s !== OVERLAY_SHELL_HOUSE).sort();
  const fresh = copies.filter((s) => !OVERLAY_SHELL_COPIES.includes(s));
  assert.deepEqual(
    fresh,
    [],
    `这些页面手抄了整屏覆盖壳而没有登记：\n${fresh.join("\n")}\n⇒ 用 <MobilePageFrame mode="overlay" …>，别复制第二份壳`,
  );
  assert.ok(
    copies.length <= OVERLAY_SHELL_COPIES.length,
    `整屏壳抄本从登记的 ${OVERLAY_SHELL_COPIES.length} 个涨到 ${copies.length} 个（${copies.join(" ")}）：只许变小`,
  );
  console.log(
    `· ㊼ 分母：扫 ${files.length} 份 .vue / 认出整屏壳 ${shells.length} 份 `
      + `（家 1 + 抄本 ${copies.length}：${copies.join(" ") || "无"}）`,
  );
});

/**
 * ㊽ DOM 监听器的「绑定 ↔ 解绑」配对（P0 那一族：事件泄漏是**静默**的，不报任何错）。
 *
 * 口径按 `(事件名, 处理函数标识)` 配对，只在**同一份文件**内认账：
 *  · 具名处理函数被 add 而同文件找不到 remove ⇒ 要么登记成"整窗生命周期的一次性接线"，要么红；
 *  · capture 旗标两侧必须一致 —— `addEventListener(x, h, {capture:true})` 配
 *    `removeEventListener(x, h)`（不带旗标）**什么都解不掉且不报错**，这是这一族最阴的失效形状；
 *  · 匿名箭头函数没法按标识配对 ⇒ 只允许出现在登记过的一次性文件里。
 * 注释里的同形文字先剥掉再数（与 ㊺/㊻/㊼ 同一口径）。
 */
const DOM_ADD = /addEventListener\(\s*["'`]([^"'`]+)["'`]\s*,\s*([A-Za-z_$][\w$]*)?\s*([^)]*)\)/g;
const DOM_REMOVE = /removeEventListener\(\s*["'`]([^"'`]+)["'`]\s*,\s*([A-Za-z_$][\w$]*)?\s*([^)]*)\)/g;

/** 把第三参归一化成 "capture" / "bubble" / "dyn"（动态值判不了，单独计数不判红）。 */
function domPhase(opts: string): "capture" | "bubble" | "dyn" {
  const o = opts.trim();
  if (!o) return "bubble";
  if (/capture:\s*true\b/.test(o) || /^true\b/.test(o)) return "capture";
  if (/capture:\s*false\b/.test(o) || /^false\b/.test(o)) return "bubble";
  if (/capture/.test(o)) return "dyn";
  return "bubble";
}

/**
 * 一次性接线（整窗生命周期，故意不解绑）。每条都要写清"为什么这不是泄漏"，
 * 并且下面那条"名单里的文件必须真的还在绑定"会把过期借口抓出来。
 */
const DOM_ONE_SHOT_FILES: { file: string; who: string }[] = [
  { file: "boot/boot.ts", who: "启动期全局错误上报与 boot 卸载：早于任何组件，活到窗口关闭" },
  { file: "i18n/index.ts", who: "系统语言变化监听：模块单例，一份窗口一个" },
  { file: "composables/useBackLayer.ts", who: "popstate 由 installed 旗标保证全窗只挂一次" },
  {
    file: "utils/uiScaleRuntime.ts",
    who: "界面缩放的 storage 跨窗口同步：每个窗口入口调一次，活到窗口关闭（缩放是整窗状态，没有卸载场景）",
  },
  {
    file: "entries/startup-error.ts",
    who: "启动失败窗的三个按钮：这扇文档只活到用户点「重试成功」或「退出」，没有第二次挂载，也没有长跑（审计 A2）",
  },
];

function auditDomListeners(code: string): {
  adds: number;
  unpaired: string[];
  phaseMismatch: string[];
  anonymous: string[];
  dyn: number;
} {
  const stripped = stripCommentsForTokens(code);
  const removes = [...stripped.matchAll(DOM_REMOVE)].map((m) => ({
    evt: m[1],
    fn: m[2] ?? null,
    phase: domPhase(m[3] ?? ""),
  }));
  const adds = [...stripped.matchAll(DOM_ADD)];
  const out = { adds: adds.length, unpaired: [] as string[], phaseMismatch: [] as string[], anonymous: [] as string[], dyn: 0 };
  for (const m of adds) {
    const evt = m[1];
    const fn = m[2] ?? null;
    const phase = domPhase(m[3] ?? "");
    if (phase === "dyn") out.dyn++;
    if (!fn) {
      out.anonymous.push(evt);
      continue;
    }
    const paired = removes.filter((r) => r.evt === evt && r.fn === fn);
    if (paired.length === 0) {
      out.unpaired.push(`${evt} ${fn}`);
      continue;
    }
    // ⚠️ 判「**每一侧**都对得上」而不是「至少一侧对得上」：同一对 (事件, 处理函数) 可能有两处解绑
    // （切换关闭 + 卸载兜底）。只要其中一处漏了 capture，那一趟就是空解绑 —— "另一处能解掉"不救它。
    if (phase !== "dyn") {
      const bad = paired.filter((r) => r.phase !== "dyn" && r.phase !== phase);
      if (bad.length > 0) out.phaseMismatch.push(`${evt} ${fn}（绑定侧 = ${phase}，有 ${bad.length}/${paired.length} 处解绑旗标不一致）`);
    }
  }
  return out;
}

test("㊽ 形状：解绑旗标不一致要报、匿名与一次性登记不报", () => {
  const mismatch = `<script setup>
window.addEventListener("scroll", onScroll, { capture: true });
onBeforeUnmount(() => window.removeEventListener("scroll", onScroll));
</script>`;
  const a = auditDomListeners(mismatch);
  assert.equal(a.phaseMismatch.length, 1, "capture 绑定 + 不带旗标解绑 = 什么都解不掉，必须报");
  assert.match(a.phaseMismatch[0], /scroll onScroll/);

  const ok = mismatch.replace("removeEventListener(\"scroll\", onScroll)", "removeEventListener(\"scroll\", onScroll, { capture: true })");
  assert.equal(auditDomListeners(ok).phaseMismatch.length, 0, "两侧一致就不该报（撤销这条断言等于把它换成更强的证据：同一语义已由上一条正向证过）");

  const noRemove = `<script setup>document.addEventListener("click", onClose);</script>`;
  assert.deepEqual(auditDomListeners(noRemove).unpaired, ["click onClose"], "具名绑定而同文件没有解绑 ⇒ 要点名");

  assert.deepEqual(auditDomListeners(`<script>/* window.addEventListener("click", foo) */</script>`).unpaired, [], "注释里的同形文字不许被数成绑定点");
  assert.equal(auditDomListeners(`<script>window.addEventListener("x", () => {});</script>`).anonymous.length, 1, "匿名处理函数按身份配不了对，要单独数出来");
});

test("㊽ 真实树：DOM 监听绑定↔解绑逐点对账（分母现数，名单不许变成过期借口）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.(vue|ts)$/.test(e.name) && !/\.test\.(vue|ts)$/.test(e.name)) files.push(full);
    }
  };
  walk(srcDir);

  const offenders: string[] = [];
  const oneShotSeen = new Set<string>();
  let totalAdds = 0;
  let totalDyn = 0;
  for (const p of files) {
    const rel = p.slice(srcDir.length + 1).replaceAll("\\", "/");
    const a = auditDomListeners(readFileSync(p, "utf8"));
    totalAdds += a.adds;
    totalDyn += a.dyn;
    const whitelisted = DOM_ONE_SHOT_FILES.find((w) => w.file === rel);
    if (a.adds > 0 && whitelisted) oneShotSeen.add(rel);
    // 一次性接线的文件豁免"没解绑/匿名"这两条（那是它的设计），但**不豁免旗标不一致**——
    // capture 两侧不一致在任何文件里都是空解绑。
    if (!whitelisted) {
      for (const u of a.unpaired) offenders.push(`${rel}: 绑了 ${u} 但同文件没有解绑`);
      for (const an of a.anonymous) {
        offenders.push(`${rel}: 匿名处理函数绑了 ${an} ⇒ 按身份无法解绑，要么具名要么登记成一次性接线`);
      }
    }
    for (const m of a.phaseMismatch) offenders.push(`${rel}: capture 旗标两侧不一致 ⇒ 解绑是空操作 ${m}`);
  }

  assert.deepEqual(
    offenders,
    [],
    `DOM 监听器有绑定没有解绑＝静默泄漏（不报错、只在长跑里长出来的那种）。名单外的格子要么补解绑，要么按 §6.59/§6.60 那个家登记：\n${offenders.join("\n")}`,
  );
  // ★ 分母口径（§6.73 改过一次，理由值得留着）：手写面从 §6.71 的 27 → §6.72 的 22 → 本批 15，每迁一处就少一条，
  // 而每少的那一侧都会让 `useEventListener(` 多一处 ⇒ **两个家加起来是守恒量**（现读 22+9 = 15+16 = 31）。
  // 所以主判据改成钉**总数下限**：它既挡"量具空扫/有人整批删监听"，又**不随迁移漂**（以前每迁一次就得手动重定下限，
  // 那是量具在跟着被量的东西走）。两个家各自的存在下限只当"这一侧不许静默清零"的兜底，取值留了余量。
  let vueUseSites = 0;
  for (const p of files) {
    vueUseSites += [...stripCommentsForTokens(readFileSync(p, "utf8")).matchAll(/useEventListener\(/g)].length;
  }
  const totalSites = totalAdds + vueUseSites;
  assert.ok(
    totalSites >= 28,
    `两个家加起来只数到 ${totalSites} 处（下限 28）⇒ 量具在空扫，或监听被整批删了（手写 ${totalAdds} + 走库 ${vueUseSites}）`,
  );
  assert.ok(totalAdds >= 13, `手写家只剩 ${totalAdds} 处（下限 13）⇒ 条件性摘挂/store-boot 级那一族该还在手写`);
  assert.ok(
    vueUseSites >= 15,
    `走库家只剩 ${vueUseSites} 处（下限 15）⇒ 库那个家没人用了，守恒量那条该按"手写面重新变大"重看`,
  );
  // 正控：每条一次性登记必须真的还在绑定，名单不许变成过期借口
  for (const w of DOM_ONE_SHOT_FILES) {
    assert.ok(oneShotSeen.has(w.file), `登记的一次性接线文件 ${w.file}（理由：${w.who}）今天没有任何 addEventListener ⇒ 该从名单里删掉`);
  }
  console.log(
    `· ㊽ 分母：扫 ${files.length} 份生产码 / 手写绑定点 ${totalAdds} 处（动态旗标 ${totalDyn}）/ `
      + `VueUse 托管 ${vueUseSites} 处 / 一次性登记 ${oneShotSeen.size} 份 / 未配对 0 / 旗标不一致 0`,
  );
});

test("㊾ 「localStorage 会抛」这一族只有一个家（§6.80 新增）", async () => {
  const fsp = await import("node:fs");
  const pth = await import("node:path");
  const { fileURLToPath } = await import("node:url");
  const srcDir = fileURLToPath(new URL("../", import.meta.url));
  const files: string[] = [];
  const walk = (d: string) => {
    for (const e of fsp.readdirSync(d, { withFileTypes: true })) {
      const p = pth.join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (/\.(ts|vue)$/.test(e.name) && !/\.test\.ts$/.test(e.name)) files.push(p);
    }
  };
  walk(srcDir);
  // §6.81：这一半从"只认属性调用"放宽到**裸标识符** —— 把 `localStorage` 当值交出去
  // （`readStoredAppearance(localStorage)` 那一族）同样会抛，属性访问本身就是抛点。
  const DIRECT = /\b(?:local|session)Storage\b/g;
  const offenders: string[] = [];
  let consumers = 0;
  const consumerFiles = new Set<string>();
  for (const abs of files) {
    const rel = pth.relative(srcDir, abs).split(pth.sep).join("/");
    // 那个家自己就是唯一允许摸后端的地方；首帧脚本 theme-boot.js 由 vite 内联、import 不到模块，
    // 它不在 .ts/.vue 这一族里 ⇒ 天然豁免，理由写在报告 §6.80 那一格。
    if (rel === "utils/safeStorage.ts") continue;
    const lines = fsp.readFileSync(abs, "utf8").split("\n");
    lines.forEach((line, i) => {
      const t = line.trim();
      if (t.startsWith("//") || t.startsWith("*") || t.startsWith("/*")) return;
      if ([...line.matchAll(DIRECT)].length) offenders.push(rel + ":" + (i + 1) + " " + t.slice(0, 48));
    });
    const c = (lines.join("\n").match(/\bstorage(?:Get|Set|Remove)\s*\(/g) || []).length;
    if (c > 0) {
      consumers += c;
      consumerFiles.add(rel);
    }
  }
  assert.deepEqual(
    offenders,
    [],
    "生产码里又出现绕过 safeStorage 的存储直连点（SecurityError / QuotaExceededError 会把调用方整个打断）：\n"
      + offenders.join("\n"),
  );
  // 反向那半：消费面塌了（改名或失配）会让上面那句"没有直连"变成假绿
  assert.ok(consumers >= 20, "只扫到 " + consumers + " 个 storageGet/Set/Remove 调用点（下限 20）⇒ 消费面变了，上面那句不作数");
  // 「把存储当对象交出去」那一族也得留在这个家上：它们消费的是 safeStorageBackend，
  // 不在上面那句的名单里 ⇒ 单独钉一条下限，漂了就点名。
  const backendMentions = files
    .filter((abs) => !abs.endsWith("safeStorage.ts"))
    .reduce((acc, abs) => acc + ((fsp.readFileSync(abs, "utf8").match(/\bsafeStorageBackend\b/g) || []).length), 0);
  assert.ok(backendMentions >= 6, "safeStorageBackend 只被提到 " + backendMentions + " 次（下限 6）⇒ DI 那一族又漂回直连了");
  for (const need of ["stores/useAppStore.ts", "stores/useChatStore.ts", "i18n/index.ts", "layouts/ResponsiveLayout.vue"]) {
    assert.ok(consumerFiles.has(need), "§6.80 迁过来的 " + need + " 今天不再调用 safeStorage 出口 ⇒ 分母在漂");
  }
  console.log("· ㊾ 分母：扫 " + files.length + " 份生产码 / 直连点 " + offenders.length + " / 新家消费点 " + consumers + " 处（" + consumerFiles.size + " 份文件）");
});

// ---------------- ㊿ 顶部让位只剩一个出口（2026-10-20，§6.91） ----------------
/**
 * 「让开顶部」以前有两套互不相认的口径：桌面读 `--gosslan-window-safe-top`（自绘 caption），
 * 移动端读 `env(safe-area-inset-top)`（刘海 / 状态栏）。卡片形态的小弹窗两枚都没读全
 * ⇒ 用户实测「移动端弹窗上方被刘海压住」；图片预览那层则把两枚**相加** ⇒ 桌面量到工具条
 * 落在 2×caption + 16px（真几何读数 delta=60，应为 16）。
 *
 * 现在收成一枚出口：`--gosslan-safe-top = max(window, env)`。本格只管**绑定层**
 * （谁读哪一枚、有没有人又把两枚叠起来）；真几何那一半在
 * `scripts/check-ui-runtime.mjs` 的 `--only=lightbox` 段（钉 44px 后量 delta，改坏即红）。
 * ⚠️ `env()` 在 Chrome 恒 0 ⇒ 移动端那一半**浏览器里证不了**，只有真机可证（登记在 §6.91 末）。
 */
const walk691 = (dir: string, out: string[] = []): string[] => {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, e.name);
    if (e.isDirectory()) out.push(...walk691(full));
    else if (/\.(vue|css|ts)$/.test(e.name) && !e.name.endsWith(".test.ts")) out.push(full);
  }
  return out;
};
const srcDir691 = join(import.meta.dirname, "..");
/**
 * 判据读的是**代码**，不是注释：本批那条 `pt-[env(safe-area-inset-top)]` 被删掉之前，
 * 我在 BaseModal 的注释里逐字引用过它 ⇒ 整份文件当文本搜会读到注释、把已经改对的代码
 * 判成红（反向也一样：注释里提一个字就能喂饱一条缺席判据）。先剥 HTML/块/行注释。
 */
const code691 = (src: string): string =>
  src.replace(/<!--[\s\S]*?-->/g, "").replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\/\/.*$/gm, "");
/** 同一表达式里既读 window 那枚又加 env ⇒ 双计（本批要消灭的形状）。 */
const SUM_RE = /--gosslan-window-safe-top[^)]*\)\s*\+\s*env\(safe-area-inset-top/;

test("㊿ style.css 里那枚出口只定义一次，且取 max 不是相加", () => {
  const css = readFileSync(join(srcDir691, "style.css"), "utf8");
  const hits = css.match(/--gosslan-safe-top:\s*max\([^)]*\)/g) || [];
  assert.equal(hits.length, 1, "出口定义应当只有一处，实得 " + hits.length + " 处");
  assert.ok(
    /--gosslan-safe-top:\s*max\(var\(--gosslan-window-safe-top, 0px\), var\(--gosslan-inset-top\)\)/.test(css),
    "出口必须是 max(window, 统一安全区)：相加会把同一个物理避让读两遍",
  );
});

test("㊿ 生产码里没有人再把两枚相加（缺席型判据：正控 + 分母 + 反向钉一起带）", () => {
  const files = walk691(srcDir691);
  assert.ok(files.length >= 200, "只扫到 " + files.length + " 份生产码 ⇒ 路径写错了，这条是在测空气");
  const offenders = files
    .filter((f) => SUM_RE.test(code691(readFileSync(f, "utf8"))))
    .map((f) => f.slice(srcDir691.length + 1).replaceAll("\\", "/"));
  assert.deepEqual(offenders, [], "又把 caption 和安全区叠起来了：" + offenders.join(", "));
  // 正控：迁移前 ImageLightbox 就是这一串，量具抓得住它（抓不住 ⇒ 上面那条 deepEqual 是空的）。
  assert.ok(
    SUM_RE.test("{ top: 'calc(var(--gosslan-window-safe-top, 0px) + env(safe-area-inset-top, 0px) + 1rem)' }"),
    "签名认不出旧形状 ⇒ 这一格在测空气",
  );
  // 反控：单独读任何一枚都**不是**双计，别把正常的 max 出口本身也判成 offender。
  assert.ok(!SUM_RE.test("top: var(--gosslan-window-safe-top)"));
  assert.ok(!SUM_RE.test("padding-top: env(safe-area-inset-top)"));
  // 反向钉：这枚 window 变量仍然有真消费者（遮罩 + 桌面覆盖），不许因为"统一"就把它删了。
  const windowUsers = files.filter((f) => /var\(--gosslan-window-safe-top/.test(code691(readFileSync(f, "utf8"))));
  assert.ok(windowUsers.length >= 2, "--gosslan-window-safe-top 的消费者只剩 " + windowUsers.length + " 处");
});

test("㊿ BaseModal：卡片与 max-h 读出口、遮罩故意读 window、整屏面板不再自己加 env", () => {
  const src = code691(readFileSync(join(srcDir691, "components", "BaseModal.vue"), "utf8"));
  assert.equal((src.match(/top-\[var\(--gosslan-safe-top\)\]/g) || []).length, 1, "外壳的 top 只该有一处读出口");
  assert.ok(src.includes("max-h-[calc(100vh-var(--gosslan-safe-top)-2rem)]"), "卡片 max-h 必须扣同一枚出口");
  assert.ok(src.includes("top-[var(--gosslan-window-safe-top)]"), "遮罩要继续读 window 那枚（移动端=0 才铺满刘海区）");
  assert.ok(!/pt-\[env\(safe-area-inset-top/.test(src), "整屏面板里那句自己加的 env 该删了：外壳已经让位，两层都让就是双计");
});

test("㊿ 图片灯箱：外壳读出口、那个只为绕过 caption 而存在的 topInset prop 已删净", () => {
  const lb = code691(readFileSync(join(srcDir691, "components", "message", "ImageLightbox.vue"), "utf8"));
  assert.ok(/top-\[var\(--gosslan-safe-top,0px\)\]/.test(lb), "预览外壳要读出口");
  assert.ok(!/topInset/.test(lb), "prop 还在（" + (lb.match(/topInset/g) || []).length + " 处）：外壳已经读同一枚，它是没有活干的兼容层");
  // 2026-11-05（拍板 B）：桌面独立预览窗已删除 ⇒ 原来"预览窗不许手动传 top-inset"那半条
  // 跟着窗口一起消失（再断言 `PreviewWindow.vue` 的存在就是让判据空转）。
  // 页面级整屏覆盖（没有外层 shell 让它们靠）必须继续读统一出口 —— 这条不许被"统一"顺手删掉。
  const pageOwners = ["components/MobilePageFrame.vue", "components/FavoritePanel.vue"]
    .filter((r) => /pt-\[var\(--gosslan-inset-top\)/.test(code691(readFileSync(join(srcDir691, r), "utf8"))));
  assert.equal(pageOwners.length, 2, "页面级覆盖壳自己读安全区的那两格被动了：" + pageOwners.join(","));
});

// ── 51. 图标单一家（专项 §三，§6.92）──────────────────────────────────
// 「禁止自行绘制 SVG 图标、手写图标路径」这句要能被机器咬住：
//   · 导航图标已全部走 `lucide-vue-next`（用户 2026-10-22：统一到标准图标库），
//     `navIconPaths.ts` 已删除 ⇒ 不再有"造型数据的家"这个例外；
//   · 组件里内联 <svg> 元素只许在 TitleBar.vue（OS 窗口控件，造型必须逐平台贴着真实标题栏，
//     不是应用功能图标）。
// BackArrow 此前把 lucide `chevron-left` 的 path **逐字抄进模板**（"m15 18-6-6 6-6"），
// 本轮换成库组件 —— 所以这条判据里它属于"不许再长回去"的那一格。
const SVG_ELEM_692 = /<svg[\s>][\s\S]*?<\/svg>/;
const PATH_ATTR_692 = /d\s*[:=]\s*"M/;   // 两种写法都算：模板属性 d="M…" 与数据对象 d: "M…"
// 内联 svg 只允许两处：TitleBar（窗口字形）与 BubbleTail（气泡尾巴的叶形）。
// 后者是**形状**不是图标：它要同时给出曲率连续的外缘与沿边界的 1px 描边，border/圆角拼不出来
// （用户 2026-10-23：尾巴上边不丝滑、与气泡边框接不上），而且必须是**一个家** ——
// 五个气泡组件都改成引用它，禁止各自再画一份。
const SVG_HOMES_692 = ["components/TitleBar.vue", "components/message/BubbleTail.vue"];
const listVue692 = (dir: string, acc: string[] = []): string[] => {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.isDirectory()) listVue692(join(dir, e.name), acc);
    else if (e.name.endsWith(".vue")) acc.push(join(dir, e.name));
  }
  return acc;
};
const rel692 = (p: string): string => p.slice(srcDir691.length + 1).split("\\").join("/");

test("51 分母：src 下的 .vue 数不许少于 60（分母塌了整条判据会白过）", () => {
  const n = listVue692(srcDir691).length;
  assert.ok(n >= 60, "只扫到 " + n + " 个 .vue");
});

test("51 内联 <svg> 元素的家恰好是 TitleBar（多一个自绘图标 ⇒ 这里红）", () => {
  const hits = listVue692(srcDir691)
    .filter((f) => SVG_ELEM_692.test(code691(readFileSync(f, "utf8"))))
    .map(rel692)
    .sort();
  assert.deepEqual(hits, [...SVG_HOMES_692].sort(), "内联 svg 的家不是登记的那个：" + hits.join(","));
  // 正控：这条判据认的是**元素**，不是文本里出现 <svg 三个字。
  assert.ok(SVG_ELEM_692.test('<svg viewBox="0 0 1 1"><path d="M0 0z" /></svg>'), "正控没匹配上 ⇒ 量具坏了");
  // 反控：GroupTasksBoard 的注释里就写着 `<svg>`，它必须**不**被算成家（按元素解析，不按行）。
  const gt = code691(readFileSync(join(srcDir691, "components", "GroupTasksBoard.vue"), "utf8"));
  assert.ok(!SVG_ELEM_692.test(gt), "GroupTasksBoard 只有注释提到 svg，却被量具认成了家");
});

test("51 手写图标路径只许在 TitleBar（*.test.ts 里的是合成针，不算）", () => {
  const files = listVue692(srcDir691).filter((f) => !f.endsWith(".test.ts"));
  const hits = files
    .filter((f) => PATH_ATTR_692.test(code691(readFileSync(f, "utf8"))))
    .map(rel692)
    .sort();
  assert.deepEqual(
    hits,
    ["components/TitleBar.vue", "components/message/BubbleTail.vue"],
    "手写图标路径的落点变了：" + hits.join(","),
  );
});

test("51 BackArrow：两档造型都出自 lucide，且 iOS 那档的分支不许被顺手抹平", () => {
  const src = code691(readFileSync(join(srcDir691, "components", "ui", "BackArrow.vue"), "utf8"));
  assert.ok(!SVG_ELEM_692.test(src), "BackArrow 又长出内联 svg 了");
  assert.ok(!/m15 18-6-6 6-6/.test(src), "库里的 chevron-left 又被抄了一遍");
  // 锚点已随图标入口迁移：两个箭头不再各自 import lucide 组件，而是统一走 `Icon.vue`
  // 的 registry 键（`chevron-left` / `arrow-left` 仍是 lucide 造型）。
  assert.ok(/import Icon from "@\/components\/ui\/Icon\.vue"/.test(src), "两个箭头都该走 Icon.vue 这一入口");
  assert.ok(
    /<Icon name="chevron-left" v-if="isIOS"/.test(src) && /<Icon name="arrow-left" v-else/.test(src),
    "按平台给原生观感这件事是用户定的口径，不许并成一枚",
  );
});

// ---------------- 52 「本窗口有自绘 caption」只有一个写者（2026-10-20，§6.94） ----------------
/**
 * `--gosslan-window-safe-top` 说的是"**这条窗口顶部有一条 caption，内容要让开**"，
 * 而画 caption 的人是 `TitleBar`，画不画由它的 `isMobile` **prop** 决定。
 * 改前那版把这条 CSS 挂在 `html:not(.is-mobile)` 上 —— 那是**布局档**（平台优先、
 * 宽度 ≤767 兜底，见 `resolveMobileLayout`），两个判据不是一件事：
 * `AuxWindowShell.vue:47` 与 `LogViewer.vue:236` 用 TitleBar 时**不传** isMobile（默认 false
 * ⇒ 永远画），于是日志窗（`tauri.conf` 侧默认 760×560）和任何拖窄的辅助窗
 * 「画着 caption 却报告没有 caption」⇒ 顶边算成 0，预览遮罩连右上工具条一起压进标题带。
 *
 * 现在类由 TitleBar 自己写。本条判据钉的就是「写的人 = 画的人」这一对绑定；
 * 真几何那一半在 `--only=caption` 段（窄档 + 有 caption ⇒ 遮罩仍让开，改坏即红）。
 */
const CSS_KEY_694 = /html\.has-caption\s*\{[^}]*--gosslan-window-safe-top:\s*var\(--gosslan-title-h\)/;
const LAYOUT_KEY_694 = /html:not\(\.is-mobile\)\s*\{[^}]*--gosslan-window-safe-top/;

test("52 让位的键是 has-caption，而且只挂这一处（布局档那条已经拆掉）", () => {
  const css = code691(readFileSync(join(srcDir691, "style.css"), "utf8"));
  assert.equal((css.match(/--gosslan-window-safe-top:\s*var\(--gosslan-title-h\)/g) || []).length, 1,
    "桌面覆盖的定义处应当只有一处");
  assert.ok(CSS_KEY_694.test(css), "--gosslan-window-safe-top 的桌面覆盖必须挂在 html.has-caption 上");
  assert.ok(!LAYOUT_KEY_694.test(css),
    "又把它挂回布局档了：窄起来的桌面辅助窗画着 caption，却会被判成「没有 caption」");
  // 正控：针认得出旧形状（认不出 ⇒ 上面那条缺席断言在测空气）
  assert.ok(LAYOUT_KEY_694.test("html:not(.is-mobile) { --gosslan-window-safe-top: var(--gosslan-title-h); }"),
    "缺席针认不出改前的形状 ⇒ 它咬不住");
});

test("52 has-caption 的写者恰好是 TitleBar 一处，且与 caption 的渲染条件是同一个判断", () => {
  const files = walk691(srcDir691);
  assert.ok(files.length >= 200, "只扫到 " + files.length + " 份生产码 ⇒ 路径写错了，这条是在测空气");
  // 写者 ≠ 提过这个名字的地方：CSS 那一处是**读者**（拿它当选择器），把它算成写者这条就恒红了。
  const WRITE_694 = /classList\.(?:toggle|add|remove)\(\s*["']has-caption["']/;
  const writers = files
    .filter((f) => WRITE_694.test(code691(readFileSync(f, "utf8"))))
    .map((f) => f.slice(srcDir691.length + 1).replaceAll("\\", "/"));
  assert.deepEqual(writers, ["components/TitleBar.vue"],
    "「这条窗有 caption」不该有第二个写者（实得 " + writers.join(",") + "）");
  // 正控：针认得出"别的组件也去写"这件事（认不出 ⇒ 上面那条 deepEqual 是空的）
  assert.ok(WRITE_694.test(`document.documentElement.classList.toggle("has-caption", !m)`),
    "写者针认不出形状 ⇒ 这一格在测空气");
  assert.ok(!WRITE_694.test("html.has-caption { --gosslan-window-safe-top: var(--gosslan-title-h); }"),
    "CSS 那条选择器是读者，不许被算进写者名单");
  const tb = code691(readFileSync(join(srcDir691, "components", "TitleBar.vue"), "utf8"));
  assert.ok(/v-if="!isMobile"/.test(tb), "caption 自己的渲染条件不在了：写者与画者已不是同一处判断");
  assert.ok(/classList\.toggle\("has-caption", !mobile\)/.test(tb),
    "那个类不再跟着 isMobile 翻 ⇒ 主窗拖窄/放大时会让位状态停在中途");
  // 反向钉：读侧消费者还在（别把出口删了来"满足"这条）
  const users = files.filter((f) => /var\(--gosslan-window-safe-top/.test(code691(readFileSync(f, "utf8"))));
  assert.ok(users.length >= 2, "--gosslan-window-safe-top 的消费者只剩 " + users.length + " 处");
});

// ---------------- 53 「回车 = 一个动作」的可编辑字段必须过输入法守卫（2026-10-20，§6.95） ----------------
/**
 * 用户 2026-09-12 报的原话是「输入拼音，按回车应该是把拼音字母落下来……中文却发出去了」。
 * `composables/useImeEnterGuard` 的文档自己把规矩写成**普适**的一条：
 * 「只要某处"回车 = 触发一个动作"（发送、打开搜索、提交表单），就会踩同一个坑」。
 * 而本批改前，全仓只有 3 处接了守卫，另外 9 处（组名、任务标题、自定义分类、链接名、
 * 昵称、中继地址/token、接入点）都让业务码自己 `@keyup.enter="保存"` ——
 * 其中 6 个字段是**注定会被打中文**的自由文本，代价是把半成品存进库。
 *
 * 所以这条判据钉的不是"某个文件里有守卫"，而是**轴**：
 * 凡「可编辑元素 + keydown/keyup 绑定」⇒ 该文件必须引这个家。漏一处就红。
 *
 * ⚠️ 2026-10-23 又量到第二型：模板写 `ime.enter(fn)`（没传 `$event`）时，
 *    Vue 把内联绑定编译成 `($event) => ime.enter(fn)` —— 返回的处理器被丢掉，
 *    回车**静默不执行**。全仓 16 处当时都是这个形状，用户的原话正是"不用每次自己手点"。
 *    所以这条同时钉「引家」和「内联调用必须拿到事件」两件事。
 *
 * ⚠️ 解析按**起始标签**逐元素走，不按行：本仓的 `<input>` 属性是跨 6~10 行写的，
 *    按行搜 `@keydown.enter` 会把"标签是 input"这个前提丢掉（也就会把 tabindex 卡片算进来）。
 */
const EDITABLE_TAG_693 = /^(input|textarea)$/i;
const KEY_BIND_693 = /(?:@|v-on:)(?:keydown|keyup)(?:\.[a-z-]+)*[=]/i;
const ENTER_BIND_693 = /(?:@|v-on:)(?:keydown|keyup)(?:\.[a-z-]+)*\.enter\b/i;
const GUARD_REF_693 = /useImeEnterGuard|isImeKey/;
/**
 * 模板内联绑定里调用了 `ime.enter(fn)` 却没把事件传进去的那些。
 *
 * Vue 把 `@keydown.enter="ime.enter(fn)"` 编译成 `($event) => ime.enter(fn)`：
 * 表达式执行了，但**返回的处理器被丢掉**，动作永远不执行。2026-10-23 探针实测：
 * 补上 `$event` 之前，链接表单的回车「按了、preventDefault 也发生了，但 saveDraft 一次都没跑」。
 * 所以「引了这个家」还不够，内联绑定必须写成 `ime.enter(fn, $event)`（或把返回值绑成处理器）。
 */
const INLINE_KEY_ATTR_693 = /(?:@|v-on:)(?:keydown|keyup)(?:\.[a-z-]+)*\s*=\s*"([^"]*)"/gi;
function inlineEnterWithoutEvent693(text: string): string[] {
  const bad: string[] = [];
  for (const { tag, attrs } of startTags693(text)) {
    for (const m of attrs.matchAll(INLINE_KEY_ATTR_693)) {
      if (/ime\.enter\(/.test(m[1]) && !/\$event/.test(m[1])) bad.push(`${tag}: ${m[1]}`);
    }
  }
  return bad;
}

/** 从源码里摘出每个**起始标签**的 `{tag, attrs}`（属性里的引号、跨行都算进同一个元素）。 */
function startTags693(text: string): Array<{ tag: string; attrs: string }> {
  const out: Array<{ tag: string; attrs: string }> = [];
  for (let i = 0; i < text.length; i++) {
    if (text[i] !== "<") continue;
    if (text[i + 1] === "!" || text[i + 1] === "/") continue;
    let j = i + 1;
    while (j < text.length && /[A-Za-z0-9_.-]/.test(text[j])) j++;
    const tag = text.slice(i + 1, j).toLowerCase();
    if (!tag) continue;
    let k = j;
    let q = "";
    while (k < text.length) {
      const c = text[k];
      if (q) { if (c === q) q = ""; } else if (c === '"' || c === "'") q = c; else if (c === ">") break;
      k++;
    }
    out.push({ tag, attrs: text.slice(j, k) });
    i = k;
  }
  return out;
}
/** 该源码里「可编辑元素 + 挂了 key/keyup 绑定」的那些起始标签。 */
const editableKeyBinds693 = (text: string): Array<{ tag: string; attrs: string }> =>
  startTags693(text).filter(({ tag, attrs }) =>
    (EDITABLE_TAG_693.test(tag) || /contenteditable/i.test(attrs)) && KEY_BIND_693.test(attrs));

test("53 可编辑元素上的按键绑定：必须引输入法守卫这个家，且 ime.enter 必须拿到 $event（漏一处就红）", () => {
  const files = walk691(srcDir691).filter((f) => f.endsWith(".vue"));
  assert.ok(files.length >= 60, "只扫到 " + files.length + " 份 .vue ⇒ 分母塌了，下面是在测空气");
  const missing = [];
  const droppedEvent = [];
  let enterBinds = 0;
  let keyBinds = 0;
  for (const f of files) {
    const src = code691(readFileSync(f, "utf8"));
    const binds = editableKeyBinds693(src);
    keyBinds += binds.length;
    enterBinds += binds.filter((b) => ENTER_BIND_693.test(b.attrs)).length;
    if (binds.length && !GUARD_REF_693.test(src)) {
      missing.push(rel692(f) + "(" + binds.map((b) => b.tag).join(",") + ")");
    }
    const bad = inlineEnterWithoutEvent693(src);
    if (bad.length) droppedEvent.push(rel692(f) + "(" + bad.join(" | ") + ")");
  }
  assert.deepEqual(missing, [], "这些可编辑字段挂了按键动作却没引守卫：" + missing.join(" "));
  assert.deepEqual(droppedEvent, [],
    "模板里 ime.enter(fn) 没传 $event（Vue 会丢掉返回的处理器，回车静默失效）：" + droppedEvent.join(" "));
  // 分母现算 + 下限：提取器一旦漂成认不出（比如只按行搜），上面那条会白过。
  assert.ok(keyBinds >= 10, "只认出 " + keyBinds + " 处「可编辑元素+按键绑定」，比这批的实测值少 ⇒ 提取器漂了");
  assert.ok(enterBinds >= 9, "只认出 " + enterBinds + " 处 Enter 提交，改前实测是 11 ⇒ 提取器漂了");
});

test("53 量具自己：正控认得出漏守卫的输入框，反控不许把 tabindex 卡片算进来", () => {
  // 正控：跨行写的 input + keyup.enter —— 改前那 9 处就是这个形状，认不出它 ⇒ 判据咬不住
  const pos = editableKeyBinds693(`<template>
  <input
    v-model="name"
    class="w-full"
    @keyup.enter="saveName"
  />
</template>`);
  assert.equal(pos.length, 1, "正控没被认出来（跨行属性）：" + JSON.stringify(pos));
  assert.ok(ENTER_BIND_693.test(pos[0].attrs), "正控没被认成 Enter 提交");
  // 反控：非可编辑元素上的 .enter 不该进分母（否则有人删掉列表项的回车绑定就能"满足"那条）
  assert.equal(editableKeyBinds693(`<li tabindex="0" @keydown.enter.prevent="openConv(c)">x</li>`).length, 0,
    "tabindex 卡片被算成可编辑字段了 —— 那里根本不会有输入法组合");
  // 反控之二：属性值里带 ">" 的引号内文本不许提前结束标签
  const quoted = editableKeyBinds693(`<input :placeholder="a > b ? 'x' : '搜索'" @keydown.enter="save" />`);
  assert.equal(quoted.length, 1, "引号里的 > 把标签切断了：" + JSON.stringify(quoted));
  // 正控：丢 `$event` 的写法必须被认出来；反控：传了事件（或直接绑处理器）不许误伤。
  assert.equal(inlineEnterWithoutEvent693(`<input @keydown.enter="ime.enter(save)" />`).length, 1,
    "丢 $event 的内联写法没被认出来 ⇒ 上面那条缺席断言在测空气");
  assert.equal(inlineEnterWithoutEvent693(`<input @keydown.enter="ime.enter(save, $event)" />`).length, 0,
    "正确写法被误判成丢事件");
  assert.equal(inlineEnterWithoutEvent693(`<input @keydown.enter="ime.enter(save)($event)" />`).length, 0,
    "显式调用返回处理器的写法被误判成丢事件");
});

test("53 家还是那一个：四个出口齐、enter 走 isImeKey、模板接线统一成 ime.enter", () => {
  const home = readFileSync(join(srcDir691, "composables", "useImeEnterGuard.ts"), "utf8");
  for (const exit of ["onStart", "onEnd", "isIme", "enter"]) {
    assert.ok(new RegExp(exit + "\\s*:").test(home), "composable 少了 " + exit + " 这个出口");
  }
  assert.equal((home.match(/isImeKey\(/g) || []).length, 2,
    "enter 与 isIme 必须都走 utils/ime 那一份判定（各 1 次），不许在这儿另写 e.isComposing");
  assert.ok(!/e\.isComposing/.test(home), "家自己不许手写单条 isComposing —— 那正是原缺陷的成因");

  const files = walk691(srcDir691).filter((f) => f.endsWith(".vue"));
  const wired = files.filter((f) => /ime\.enter\(/.test(code691(readFileSync(f, "utf8"))));
  assert.ok(wired.length >= 5,
    "ime.enter 的模板接线只剩 " + wired.length + " 处 —— 退回逐处手包事件函数就等于把这条规矩交给人记");
  const users = files.filter((f) => GUARD_REF_693.test(code691(readFileSync(f, "utf8"))));
  assert.ok(users.length >= 8, "引这个家的文件数掉到 " + users.length + "（实测 9 处 Enter 提交分布在 8 个文件里）");
});

// ── 54. 字号令牌（专项 §四，2026-10-20）────────────────────────────────
// 不是"把 265 处换成 6 个名字"就完：像素必须逐档不变，且行高不许被 Tailwind 默认值改掉。
test("㊿ 字号只走令牌：生产码 0 处 text-[NNpx]，且画板字阶像素/行高映射与 config 对齐", () => {
  const ARB = /text-\[[0-9][0-9]*px\]/;
  const files = walk691(srcDir691).filter((f) => !f.endsWith(".css"));
  assert.ok(files.length >= 200, "只扫到 " + files.length + " 份生产码 ⇒ 路径写错了，这条是在测空气");
  const offenders = files
    .filter((f) => ARB.test(code691(readFileSync(f, "utf8"))))
    .map((f) => f.slice(srcDir691.length + 1).replaceAll("\\", "/"));
  assert.deepEqual(offenders, [], "又写死了字号（应为 micro/caption/meta/fine/small/body/emphasis/row/title/heading/page/title-lg/display）：" + offenders.join(", "));

  // 正控：迁移前的真实形状必须被认出来；反控：令牌名本身不是 offender。
  assert.ok(ARB.test("class=\"text-[13px]\""), "签名认不出旧形状 ⇒ 这一格在测空气");
  assert.ok(!ARB.test("class=\"text-body\""));

  /**
   * 2026-11-20 补漏：㊿ 原来只扫 Tailwind 的 `text-[NNpx]`，`<style>` 里的
   * `font-size: NNpx` 完全在守卫面外（DESIGN-HANDOFF 里登记为"靠人审"的那条）。
   * 现在按同一张档位表判：值必须是已登记的像素（micro…display），
   * 否则就是又长出一套字号 —— 这类只在某个组件里出现，肉眼几乎发现不了。
   */
  const REGISTERED_PX = new Set([11, 12, 12.5, 13, 14, 14.5, 15, 17, 18, 20, 22]);
  // ⚠️ 正控用**不带 g** 的签名：带 g 的 `test()` 会推进 lastIndex，
  // 随后的 `matchAll` 会从那个位置起扫 ⇒ 每个块的第一处被跳过（本轮实测踩过：
  // 注入 13.5px 仍然全绿）。扫描用字面量正则，每次都是新的。
  assert.ok(/font-size:\s*[0-9.]+px/.test("<style>.a { font-size: 13.5px }</style>"), "签名认不出 scoped CSS 字号");
  assert.ok(!REGISTERED_PX.has(13.5), "13.5 不在档位表里，反例才成立");
  const styleOffenders: string[] = [];
  for (const f of files) {
    const src = code691(readFileSync(f, "utf8"));
    const rel = f.slice(srcDir691.length + 1).replaceAll("\\", "/");
    for (const block of src.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)) {
      for (const m of block[1].matchAll(/font-size:\s*([0-9.]+)px/g)) {
        if (!REGISTERED_PX.has(Number(m[1]))) styleOffenders.push(`${rel} → ${m[1]}px`);
      }
    }
  }
  assert.deepEqual(
    styleOffenders,
    [],
    "scoped CSS 里写了不在字阶表里的字号（要么改用令牌类，要么先把新档登记进 tailwind.config 与这张表）：" +
      styleOffenders.join(", "),
  );

  const cfg = readFileSync(join(srcDir691, "..", "tailwind.config.js"), "utf8");
  /**
   * 2026-12-11（Apple 标准批次）：字号刻度从"全部继承行高"收紧成**一套显式行高**——
   * caption 11/16、meta 12/16、body 14/20。原先裸 text-xs/text-sm 自带 16/20px 行高，
   * 语义档继承父级 ⇒ 同一语义的字号行高两套；全量迁移到语义档后把行高钉在这里，
   * 迁移是像素级的（12/16、14/20 与旧裸档完全一致），并不存在"整站变紧"。
   * 其余档位继续 inherit（它们不参与本次迁移，动它们是另一场评审）。
   */
  const EXPLICIT_LEADING: Record<string, string> = { caption: "16px", meta: "16px", body: "20px" };
  for (const [name, px] of [
    // 2026-11-06 第 6 段统一抬档：micro 10 → 11（与 caption 同值、语义不同）。
    ["micro", 11],
    ["caption", 11],
    ["meta", 12],
    // 2026-11-06 对稿：画板 `rprev` / 空态说明 12.5px，不再并进 meta。
    // 锚点随被钉住的值一起搬（AGENTS「判据搬迁必须同时搬锚点」）：
    // 下面仍断言 `text-[13px]` 会被 ARB 认出 ⇒ 新增档位不许退回内联像素。
    ["fine", 12.5],
    // 画板 Foundations `small 13/18`。
    ["small", 13],
    // 2026-11-06 对稿：正文档由 13 抬到 14（画板 Foundations body = 14/20，
    // 与 CSS 变量 --gosslan-text-body 同值）。锚点随被钉住的值一起搬。
    ["body", 14],
    ["emphasis", 14],
    // 桌面列表行姓名（画板 `.rname` 14.5/19）。
    ["row", 14.5],
    ["title", 15],
    // 2026-11-06 对稿：页面级标题 17（画板 `.listHead h2` 17/22、tokens title 17/24）。
    ["heading", 17],
    // 移动端一级页顶栏标题（画板 MobileChats `.topbar h1` 18/23）。
    ["page", 18],
    // 移动端列表空态标题（画板 MobileEmpty `.empty h2` 20/26）。
    ["title-lg", 20],
    // 空态标题 22（画板 `.haloWrap h3` 22/28）。
    ["display", 22],
  ] as const) {
    // kebab 档位（title-lg）在 config 里必须加引号，两种写法都认；值仍被钉死。
    const leading = EXPLICIT_LEADING[name] ?? "inherit";
    const hit =
      cfg.includes(`${name}: ["${px}px", { lineHeight: "${leading}" }]`) ||
      cfg.includes(`"${name}": ["${px}px", { lineHeight: "${leading}" }]`);
    assert.ok(
      hit,
      `字号令牌 ${name} 必须是 ${px}px 且 line-height: ${leading}` +
        (leading === "inherit" ? "（行高被默认值改掉＝整站变紧）" : ""),
    );
  }
});

/**
 * 列表行的「长按 = 右键菜单」曾有两个**逐字相同**的实现（会话行 / 好友行）：
 * 各自的计时器、10px 容差、click 抑制，注释里靠"与另一个文件一致"维持同步。
 * 这条钉住"只有一份"：判据读代码（剥注释），两个组件只许绑定共享 composable。
 */
test("51 列表行长按只有一份实现：两个列表项都走 usePressMenu，且不许再自带计时器", () => {
  const items = [
    "components/conversation/ConversationListItem.vue",
    "components/conversation/FriendListItem.vue",
  ];
  for (const rel of items) {
    const src = code691(readFileSync(join(srcDir691, rel), "utf8"));
    assert.match(src, /usePressMenu</, `${rel} 必须用共享的长按实现`);
    assert.match(src, /press\.consumeSuppressedClick\(\)/, `${rel} 的点击入口必须问"这次 click 该不该丢"`);
    assert.doesNotMatch(src, /setTimeout\(/, `${rel} 里又出现了自己的长按计时器`);
    assert.doesNotMatch(src, /PRESS_MOVE_TOLERANCE|LONG_PRESS_MS/, `${rel} 不许再自己记 500ms / 10px 这两个阈值`);
  }
  const composable = code691(readFileSync(join(srcDir691, "composables/usePressMenu.ts"), "utf8"));
  assert.equal(
    (composable.match(/setTimeout\(/g) ?? []).length,
    1,
    "长按计时器只许在 usePressMenu 里出现一次（两份就是回到了重构前）",
  );
  assert.match(composable, /haptic\("heavy"\)/, "长按触觉是菜单弹出的反馈，别在重构里丢");
});

/**
 * 弹窗内嵌列表的三态（加载 / 空 / 错误）：各写一段内联 div 是这仓最老的重复形状之一，
 * 共享目录此前连加载态都没有 ⇒ 打开弹窗先是一片空白，用户分不清"在读"与"对方没文件"。
 * 这条钉住三个面板都走 StateBlock 的 compact 形态。
 */
test("52 弹窗列表三态走 StateBlock：不允许再各写一段内联 div", () => {
  // 2026-11-06 第 6 段把「面板级三态」全部收进 StateBlock：这里的清单就是收口后的全集，
  // 少一个 kind 说明那个面板又长回了手写块（或状态被删掉）。
  const cases = [
    { rel: "components/ShareDirectory.vue", kinds: ["loading", "empty", "error"] },
    { rel: "components/GroupFilesPanel.vue", kinds: ["loading", "empty", "error"] },
    { rel: "components/DevDiagPanel.vue", kinds: ["loading", "error"] },
    { rel: "components/ConversationList.vue", kinds: ["empty", "error"] },
    { rel: "components/TaskCenter.vue", kinds: ["empty", "error"] },
    { rel: "components/LinksList.vue", kinds: ["loading", "empty", "error"] },
    { rel: "components/LogViewer.vue", kinds: ["empty", "error"] },
    { rel: "components/search/ChatSearchDialog.vue", kinds: ["loading", "empty", "error"] },
    { rel: "components/GroupTasksBoard.vue", kinds: ["loading", "empty", "error"] },
    { rel: "components/GroupMemberPanel.vue", kinds: ["loading", "empty", "error"] },
    { rel: "components/settings/NetworkSection.vue", kinds: ["empty"] },
    { rel: "components/FavoritePanel.vue", kinds: ["empty", "error"] },
    { rel: "components/message/ForwardModal.vue", kinds: ["empty"] },
    { rel: "components/GroupCreateModal.vue", kinds: ["empty"] },
    { rel: "components/AddFriendModal.vue", kinds: ["loading"] },
  ];
  for (const c of cases) {
    const src = code691(readFileSync(join(srcDir691, c.rel), "utf8"));
    for (const k of c.kinds) {
      assert.ok(src.includes(`kind="${k}"`), `${c.rel} 缺少 kind="${k}" 的统一状态块`);
    }
    assert.doesNotMatch(src, /role="alert" class="space-y-2 py-4/, `${c.rel} 又长回手写错误块`);
    assert.doesNotMatch(
      src,
      /flex items-center justify-center gap-2 py-8/,
      `${c.rel} 又长回手写加载块`,
    );
  }
});

/// P2-12：收藏预览不能把 objectURL 当永久值 —— blobLru 逐出时会 revoke，
/// 死字符串仍是 truthy；灯箱必须向缓存现取，缩略图坏了要能重载。
test("收藏预览不缓存裸 objectURL：灯箱现取、缩略图坏了重载", () => {
  const src = readFileSync(new URL("../components/FavoritePanel.vue", import.meta.url), "utf8");
  assert.match(src, /favoritePreviewUrl\(f\.id\)\s*\?\?/, "灯箱必须先向缓存要当前 URL");
  assert.match(src, /@error="refreshThumb\(/, "缩略图加载失败要触发重载");
  assert.doesNotMatch(
    src,
    /const url = thumbs\.value\[f\.id\] \?\?/,
    "不许直接信任可能已被 LRU revoke 的字符串",
  );
});

/// P3-15：待办缩略图的退避重试不能无限续命 —— 一份永远不会到的字节会让每个缩略图
/// 每 ≤30s 发 2 次 IPC，直到组件卸载。
test("待办缩略图退避重试有次数上限，用尽后落到「已被清理」", () => {
  const src = readFileSync(new URL("../components/TodoImageThumb.vue", import.meta.url), "utf8");
  assert.match(src, /MAX_RETRY_ATTEMPTS\s*=\s*10/, "必须有明确的次数上限");
  assert.match(src, /attempts\s*>=\s*MAX_RETRY_ATTEMPTS/, "到上限必须停止安排下一次");
  assert.match(src, /msg\.imageCleaned/, "用尽后要给出终态文案，而不是永远「同步中」");
});

// ---------------- motion-v 唯一入口 ----------------
//
// 用户 2026-10-22 裁决重新引入 motion-v。引入不是「每个组件各自 import」：
// 统一走 `src/utils/motion/index.ts`，升级/回滚只改一处；同时给所有 JS 动画
// 留出统一的 reduced-motion 接入点。
test("motion-v 只能从统一封装层导入（业务码不得直连）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const walk = (dir: string, acc: string[] = []): string[] => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, e.name);
      if (e.isDirectory()) walk(p, acc);
      else if (/\.(ts|vue)$/.test(e.name) && !e.name.endsWith(".test.ts")) acc.push(p);
    }
    return acc;
  };
  const files = walk(srcDir);
  assert.ok(files.length > 100, `只扫到 ${files.length} 份源码 ⇒ 遍历路径可能坏了`);
  const wrapper = join(srcDir, "utils", "motion", "index.ts");
  const re = /from\s+["']motion-v["']/;
  const offenders = files
    .filter((f) => f !== wrapper)
    .filter((f) => re.test(readFileSync(f, "utf8")))
    .map((f) => f.slice(srcDir.length + 1).replaceAll("\\", "/"));
  assert.deepEqual(offenders, [], `以下文件绕过封装层直接 import motion-v：\n${offenders.join("\n")}`);
  // 正控：封装层自己必须真的在 re-export；否则上面那句「没人直连」可以靠删掉依赖也变绿。
  assert.match(readFileSync(wrapper, "utf8"), re, "封装层没有 re-export motion-v");
  assert.ok(re.test('import { motion } from "motion-v"'), "扫描正则没匹配上合成针 ⇒ 判据空转");
  console.log(`· motion-v 唯一入口：扫 ${files.length} 份源码，直连 0 处`);
});

// ---------------- 浮层动效的进出对称 + 曲线唯一来源 ----------------
//
// 设计文档 §11.3.2「新增动效不另写曲线」与 §11.3.3「浮层进出 160–260ms」此前**没有任何机器判据**
// （全文件此前搜不到一条时长/曲线/退场类断言）。实测后果就在 2026-10-22 之前：`src/style.css` 里
// 菜单只有 `[data-state="open"]` 一条动画 ⇒ Reka 的 Presence 在关闭时等不到任何动画，
// 菜单「唰」一下直接消失；这条漂移不会让任何东西变红，而它是用户说的"不丝滑"里最大的一条。
// 两条判据的分母都从 CSS 自己解析，不手抄类名清单（手抄必漂）。
const STYLE_CSS = join(import.meta.dirname, "..", "style.css");

/** 剥掉 CSS 注释：规范里那句「用**强 ease-out**」是文档不是声明，不能算违规；
 *  反过来，判据也不能被自己写在 CSS 里的注释喂出假绿。 */
function stripCssComments(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, " ");
}

/** `transition:` / `animation:` 声明里出现的 CSS 关键字曲线（`--gosslan-ease*` 定义行本身不是声明，天然被排除）。 */
function findRawEasingCurves(css: string): string[] {
  const hits: string[] = [];
  for (const m of stripCssComments(css).matchAll(/\b(?:transition|animation)\s*:\s*([^;{}]*)/g)) {
    if (/\b(?:ease-out|ease-in-out|ease-in)\b/.test(m[1])) hits.push(m[1].trim().slice(0, 90));
  }
  return hits;
}

/** 出现过 `[data-state="open"]` 却没有任何 `[data-state="closed"]` 规则的类名 ⇒ 只有进没有出。 */
function findOverlaysWithoutExit(css: string): string[] {
  const opened = new Set<string>();
  const closed = new Set<string>();
  for (const m of stripCssComments(css).matchAll(/\.([A-Za-z0-9_-]+)\[data-state="(open|closed)"\]/g)) {
    (m[2] === "open" ? opened : closed).add(m[1]);
  }
  return [...opened].filter((name) => !closed.has(name));
}

test("动效曲线只能来自令牌：transition/animation 里不许写 CSS 关键字曲线", () => {
  // 正控：合成针必须被抓到 —— 否则"真实树 0 处"可能只是正则空转。
  assert.deepEqual(findRawEasingCurves(".a { animation: x 120ms ease-out; }"), ["x 120ms ease-out"]);
  assert.deepEqual(
    findRawEasingCurves("/* 规范里写着 强 ease-out */\n.a { transition: opacity 150ms var(--gosslan-ease); }"),
    [],
    "注释里的曲线名被当成声明 ⇒ 判据会把文档算成违规",
  );
  assert.deepEqual(findRawEasingCurves(".a { animation: x 160ms var(--gosslan-ease); }"), []);

  const css = readFileSync(STYLE_CSS, "utf8");
  const decls = [...stripCssComments(css).matchAll(/\b(?:transition|animation)\s*:/g)].length;
  assert.ok(decls > 20, `只扫到 ${decls} 条动效声明 ⇒ 遍历或正则已失效，这条判据正在空转`);
  const offenders = findRawEasingCurves(css);
  assert.deepEqual(
    offenders,
    [],
    `style.css 有 ${offenders.length} 条动效声明绕开令牌曲线（§11.3.2「新增动效不另写曲线」）：\n${offenders.join("\n")}`,
  );
  console.log(`· 曲线令牌：扫 ${decls} 条 transition/animation 声明，关键字曲线 0 处`);
});

/**
 * 「进度条不许用布局属性做动画」（§14.6）的**仓库级**判据。
 *
 * 为什么需要它（2026-10-22 当晚实测到的复发）：S-5 把 `ChatWindow` 那一块从
 * `transition-[width]` 改成 `transform: scaleX`，但**只改了那一个组件、没留仓库级判据**；
 * 几小时后「应用内更新」的进度条又把 `transition-[width]` + `width:%` 写了回来
 * （`settings/UpdatePanel.vue`）。单点修复没有判据 = 下一个人重新犯一次。
 *
 * 分母从真实 `.vue` 文件现数，不手抄清单：遍历失效时这条会先报"扫到的文件太少"，
 * 而不是安静地判零处违规。只扫模板（缺陷只可能出现在模板的 class 里）——
 * 本测试文件自己就写着 `transition-[width]` 这几个字，把 `.ts` 也扫进来等于让判据咬自己。
 */
test("进度动画不许动布局属性：组件里的 transition-[width]/[height] 必须为 0", () => {
  const LAYOUT_ANIM = /transition-\[(width|height|top|left|right|bottom)\]/;
  // 正控：判据必须咬得住那种写法，否则「真实树 0 处」只是正则空转。
  assert.equal(LAYOUT_ANIM.test('<div class="h-full transition-[width] duration-200">'), true);
  assert.equal(LAYOUT_ANIM.test('<div class="transition-transform duration-200">'), false);
  assert.equal(LAYOUT_ANIM.test('<div class="transition-[height]">'), true);

  const root = join(import.meta.dirname, "..");
  const offenders: string[] = [];
  let scanned = 0;
  (function walk(dir: string) {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, e.name);
      if (e.isDirectory()) {
        walk(p);
      } else if (e.name.endsWith(".vue")) {
        scanned += 1;
        for (const [i, line] of readFileSync(p, "utf8").split("\n").entries()) {
          if (LAYOUT_ANIM.test(line)) {
            offenders.push(`${p.slice(root.length + 1)}:${i + 1}  ${line.trim().slice(0, 100)}`);
          }
        }
      }
    }
  })(root);
  assert.ok(scanned >= 80, `只扫到 ${scanned} 个 .vue ⇒ 遍历已失效，这条判据正在空转`);
  assert.deepEqual(
    offenders,
    [],
    `有 ${offenders.length} 处拿布局属性做动画（§14.6 要求 transform: scaleX/translateY）：\n${offenders.join("\n")}`,
  );
});

test("浮层动效进出必须成对：只有 open 一条等于没有退场", () => {
  // 正控：缺一半的合成 CSS 必须被点名。
  assert.deepEqual(
    findOverlaysWithoutExit('.x[data-state="open"] {}\n.x[data-state="closed"] {}\n.y[data-state="open"] {}'),
    ["y"],
  );
  // 反向钉：改动前的真实 CSS 就是这条的形状（菜单只有 open）⇒ 判据曾经抓得到真缺陷，不是摆设。
  assert.ok(
    findOverlaysWithoutExit('.gosslan-menu[data-state="open"] { animation: f 140ms; }').length === 1,
    "还原到改动前的菜单形状时必须报出缺退场",
  );

  const css = readFileSync(STYLE_CSS, "utf8");
  assert.ok(css.includes('[data-state="open"]'), "真实 CSS 里扫不到浮层状态选择器 ⇒ 判据已空转");
  const missing = findOverlaysWithoutExit(css);
  assert.deepEqual(missing, [], `以下浮层只有入场、没有退场动画：${missing.join("、")}`);
  const opened = new Set(
    [...stripCssComments(css).matchAll(/\.([A-Za-z0-9_-]+)\[data-state="open"\]/g)].map((m) => m[1]),
  );
  console.log(`· 浮层进出成对：${opened.size} 个带 open 态的浮层类全部有 closed 对应`);
});

// ---------------- 文件进度必须有可读的语义出口 ----------------
//
// 10-22 审计 D-25 / R-32：文件气泡的进度条此前只是一个 `h-1` 的 div —— 没有 `role="progressbar"`、
// 没有 `aria-valuenow`，而「接收中 62% → 网络停滞 → 已取消」那行状态文案也不是 live region。
// 这类缺失**永远不会响**：视觉上一切正常，读屏用户只知道有个百分比数字（还读不到），
// 停滞与失败在无障碍通道上是同一句沉默。规范 §14 要「无障碍文本等价物」，这条是它的机器化。
// 判据只走形状计数，不写死文案：文案换了不该红，语义掉了必须红。
function countProgressbarContract(template: string): { role: number; valuenow: number; live: number } {
  return {
    role: (template.match(/role="progressbar"/g) ?? []).length,
    valuenow: (template.match(/aria-valuenow/g) ?? []).length,
    live: (template.match(/aria-live=/g) ?? []).length,
  };
}

test("文件进度条必须成对给出 progressbar 语义，状态行必须落在常驻 live region 里", () => {
  // 正控：缺一半的形状必须被数出来，否则"真实树全齐"可能只是正则空转。
  assert.deepEqual(countProgressbarContract('<div role="progressbar"></div>'), {
    role: 1,
    valuenow: 0,
    live: 0,
  });
  assert.deepEqual(
    countProgressbarContract('<div role="progressbar" aria-valuenow="40"></div><div aria-live="polite"></div>'),
    { role: 1, valuenow: 1, live: 1 },
  );

  const src = readFileSync(join(import.meta.dirname, "..", "components", "message", "MessageFileBubble.vue"), "utf8");
  const { role, valuenow, live } = countProgressbarContract(src);
  assert.ok(role >= 1, "文件进度条没有 role=\"progressbar\" ⇒ 读屏报不出这是一个进度");
  // 出现次数而不是存在性：同一段模板里每有一个 progressbar 就必须有一个当前值。
  assert.equal(valuenow, role, `progressbar ${role} 个但 aria-valuenow ${valuenow} 个 —— 有进度却没数值`);
  assert.ok(live >= 1, "状态文案行没有 live region ⇒ 「网络停滞 / 已取消」这类切换无人播报");
  // live region 必须常驻：`aria-live` 挂在带 v-if 的元素上 = 变化前节点还不在 DOM 里，播报不可靠。
  assert.ok(
    !/v-if="[^"]*"[^>]*aria-live=/.test(src),
    "live region 不许挂在 v-if 元素上（内容变化之前它必须已经存在于 DOM）",
  );
  console.log(`· 文件进度语义：progressbar ${role} 个 / aria-valuenow ${valuenow} 个 / live region ${live} 处`);
});

// ---------------- 图片不做 layout 补间 ----------------
//
// 缩略图高度会随解码从骨架高度变成真实高度；如果给它 layoutId/layout 补间，
// 切会话时就会看到「图片从底部往上拉伸」。苹果消息的做法是整列短淡入、单图瞬时落定，
// 所以这里反向钉住：缩略图这一侧**不许**再出现 layoutId。灯箱自己的 reduce 分支仍在。
test("图片气泡与灯箱都不做 layout 补间，灯箱保留 reduced-motion 开关", () => {
  const srcDir = join(import.meta.dirname, "..");
  const item = readFileSync(join(srcDir, "components", "MessageItem.vue"), "utf8");
  const bubble = readFileSync(join(srcDir, "components", "message", "MessageImageBubble.vue"), "utf8");
  const lightbox = readFileSync(join(srcDir, "components", "message", "ImageLightbox.vue"), "utf8");
  assert.ok(!/layout-id=/.test(item), "消息缩略图又传了 layoutId（会重新引入图片拉伸）");
  assert.ok(!/layout-id|layoutId/.test(bubble.replace(/<!--[\s\S]*?-->/g, "")),
    "MessageImageBubble 又在模板/脚本里消费 layoutId");
  assert.ok(!/layout-id|activeLayoutId/.test(lightbox.replace(/<!--[\s\S]*?-->/g, "")),
    "灯箱还留着单边 layoutId（没有对端，属于死契约）");
  assert.match(lightbox, /useReducedMotion/, "灯箱没有 reduced-motion 分支");
});

test("会话切换只做整列短淡入，不给消息/图片做逐项进场", () => {
  const chat = readFileSync(join(import.meta.dirname, "..", "components", "ChatWindow.vue"), "utf8");
  assert.match(chat, /const listSwitching = ref\(false\)/, "ChatWindow 没有会话切换的淡入状态");
  assert.match(chat, /function revealListAfterLayout\(\)/, "ChatWindow 没有「布局落定后再揭示」的出口");
  assert.match(chat, /:class="listSwitching \? 'opacity-0' : 'opacity-100'"/, "消息列表没有整列淡入");
  assert.ok(!/<TransitionGroup/.test(chat), "消息行不该再逐项进场（会表现成从上往下铺）");
});

test("移动端全屏搜索/群任务只留一层滚动，搜索时底栏不挂在下面", () => {
  const base = readFileSync(join(import.meta.dirname, "..", "components", "BaseModal.vue"), "utf8");
  const search = readFileSync(
    join(import.meta.dirname, "..", "components", "search", "ChatSearchDialog.vue"), "utf8");
  const panel = readFileSync(join(import.meta.dirname, "..", "components", "GroupTasksPanel.vue"), "utf8");
  const board = readFileSync(join(import.meta.dirname, "..", "components", "GroupTasksBoard.vue"), "utf8");
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(base, /contained\?: boolean/, "BaseModal 没有“页面自己管滚动”的整页开关");
  assert.match(base, /contained \? 'overflow-hidden'/, "整页 contained 仍让外层滚动");
  assert.match(search, /\bcontained\b/, "搜索没有启用单滚动整页");
  assert.match(panel, /:contained="fullscreen"/, "群任务移动端没有启用单滚动整页");
  assert.match(panel, /:fill="fullscreen"/, "群任务面板没有让看板撑满整页高度");
  assert.match(board, /standalone \|\| fill \? 'h-full min-h-0'/, "看板 fill 没有撑满高度");
  assert.match(layout, /!searchOpen\.value/, "搜索打开时底栏仍显示/可点");
});

test("群成员弹窗：头尾固定、仅 BaseModal 内容层滚动", () => {
  const panel = readFileSync(join(import.meta.dirname, "..", "components", "GroupMemberPanel.vue"), "utf8");
  assert.match(panel, /<template #header>/, "群名/免打扰/公告没有移到固定头部");
  assert.match(panel, /<template #footer>/, "任务/添加/退出没有移到固定底部");
  assert.ok(!/max-h-56\s+overflow-y-auto/.test(panel), "群成员列表又加了内层滚动");
  // ⚠️ 2026-12-01：这个文件里出现了**第二处** `<template #footer>`（「添加成员」独立弹窗自己的
  // 底部按钮）。反例 fixture 因此要按"全清"构造，否则它断言的是"还剩几个 footer"，
  // 与这条守卫的本意（主面板的头/尾必须固定、内容层滚动）无关。
  const broken = panel.replaceAll("<template #footer>", "");
  assert.notEqual(broken, panel, "反例 fixture 没替换成功");
  assert.equal(broken.includes("<template #footer>"), false);
});

test("群成员头像：复用统一成员卡，仅好友可发起聊天", () => {
  const panel = readFileSync(join(import.meta.dirname, "..", "components", "GroupMemberPanel.vue"), "utf8");
  const draft = readFileSync(join(import.meta.dirname, "..", "components", "MemberCardPopover.vue"), "utf8");
  const chat = readFileSync(join(import.meta.dirname, "..", "components", "ChatWindow.vue"), "utf8");
  // 卡片容器与内容各有且只有一个家（2026-12-02 起消息头像也用它）。
  assert.match(panel, /<MemberCardPopover/);
  assert.match(draft, /<PopoverRoot/);
  assert.match(draft, /<MemberCardBody/);
  assert.match(panel, /side="right"/);
  assert.match(panel, /canStartMemberChat\(row\.id\)/);
  assert.match(panel, /startMemberChat\(row\.id\)/);
  assert.doesNotMatch(panel, /@click="row\.isBot \? openBotDetail\(row\.bot!\) : openProfile\(row\.id\)"/);
  assert.match(chat, /function startMemberChat\(id: string\)/);
  assert.match(chat, /@start-chat="startMemberChat"/);
});

test("群聊头像先弹成员卡；卡片内「查看资料」才进统一资料页", () => {
  const item = readFileSync(join(import.meta.dirname, "..", "components", "MessageItem.vue"), "utf8");
  const chat = readFileSync(join(import.meta.dirname, "..", "components", "ChatWindow.vue"), "utf8");
  const panel = readFileSync(join(import.meta.dirname, "..", "components", "GroupMemberPanel.vue"), "utf8");
  const card = readFileSync(join(import.meta.dirname, "..", "components", "MemberCardPopover.vue"), "utf8");
  const body = readFileSync(join(import.meta.dirname, "..", "components", "MemberCardBody.vue"), "utf8");

  // ① 群消息头像：真人先弹卡片（用户 2026-12-02），机器人仍直接开详情。
  assert.match(item, /<MemberCardPopover[\s\S]{0,600}:device-id="senderId"/, "群消息头像没有接成员卡");
  assert.match(item, /@view-profile="emit\(['"]open-profile['"], senderId\)"/,
    "卡片「查看资料」没有回到统一资料入口");
  assert.match(item, /@start-chat="emit\(['"]start-chat['"], senderId\)"/,
    "卡片「发起聊天」没有上抛");
  assert.doesNotMatch(
    item,
    /@click="emit\(['"]open-profile['"], botSender \? botSender\.id : message\.sender_id\)"/,
    "头像仍直接跳资料页（绕过了成员卡）",
  );
  assert.match(chat, /@start-chat="startMemberChat"/, "消息卡片的发起聊天没有接");

  // ② 卡片内容只有一个家：成员面板与消息头像共用 MemberCardBody。
  assert.match(body, /data-member-popover/);
  assert.match(body, /data-member-start-chat/);
  assert.match(body, /data-member-view-profile/);
  assert.match(card, /<MemberCardBody/);
  assert.match(panel, /<MemberCardPopover/);
  assert.doesNotMatch(panel, /data-member-popover/, "成员面板又内联了一份卡片（两处会漂移）");
  assert.match(panel, /toggleMemberPopover\(row\.id\)/, "群成员名字没有接浮窗");
  assert.match(panel, /emit\("open-profile", id\)/, "右键查看资料没有走统一入口");
  assert.match(panel, /openBotDetail\(row\.bot!\)/, "群机器人头像没有打开详情");

  // ③ 「查看资料」仍落到统一路由；ChatWindow 对非好友保留成员面板兜底。
  const opener = readFileSync(
    join(import.meta.dirname, "..", "composables", "useOpenProfile.ts"),
    "utf8",
  );
  assert.match(opener, /pushRoute\(router, \{ name: "friend", params: \{ friendId: id \} \}\)/,
    "查看资料没有进入通讯录同一个好友资料路由");
  assert.match(chat, /if \(isGroup\.value\) membersOpen\.value = true/, "群内非好友查看资料没有兜底");
});

test("成员卡「查看资料」等导航落地再关面板（先关会把资料页退回去）", () => {
  const panel = readFileSync(join(import.meta.dirname, "..", "components", "GroupMemberPanel.vue"), "utf8");
  const chat = readFileSync(join(import.meta.dirname, "..", "components", "ChatWindow.vue"), "utf8");
  const opener = readFileSync(join(import.meta.dirname, "..", "composables", "useOpenProfile.ts"), "utf8");

  // 面板只上抛意图：自己关会把 BaseModal 压的条目 history.back 掉，把刚推进的资料页撤销。
  const fn = /function viewProfile\(id: string\) \{([\s\S]*?)\n\}/.exec(panel);
  assert.ok(fn, "viewProfile 不见了（改名就重钉这条）");
  assert.ok(!fn[1].includes('emit("close")'), "成员卡「查看资料」又先关面板了");
  assert.match(fn[1], /emit\("open-profile", id\)/, "查看资料没有上抛统一入口");

  // 父组件：先 await 导航，再关面板。
  assert.match(chat, /async function onMemberProfile\(id: string\)/, "onMemberProfile 没有改成等导航落地");
  assert.match(chat, /const navigated = await openProfileAndWait\(id\)/, "关面板前没有等导航落地");
  assert.match(chat, /if \(navigated\) membersOpen\.value = false/, "面板关闭没有和导航结果绑定");

  assert.match(opener, /async function openProfileAndWait/, "统一入口没有可等待的版本");
  assert.match(
    opener,
    /await pushRoute\(router, \{ name: "friend", params: \{ friendId: id \} \}\)/,
    "可等待版本没有 await 真正那次 push",
  );
});

test("资料页不被节点表快照驱动重绘（2026-12-02「详情页一直在闪」）", () => {
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  // 注释锚点而不是行号：文件一动行号就漂，而这段注释正是这条判据的立论处。
  const start = layout.indexOf("路由 → 会话/资料状态");
  const end = layout.indexOf("{ immediate: true },", start);
  assert.ok(start > 0 && end > start, "布局的路由 watch 找不到（改名就重钉这条）");
  const block = layout.slice(start, end);
  // 判"依赖数组里有没有这一项"，不要在整段里搜裸词 —— 上面那段注释本身就写着 `chat.peers`，
  // 用 includes 会被自己的说明文字点红（这坑本仓踩过：判据与被验对象要同一口径）。
  assert.match(block, /^\s*route\.params\.convId,\s*$/m, "前置条件不成立：截出来的不是路由 watch");
  assert.doesNotMatch(
    block,
    /^\s*chat\.(peers|friends|groups|pendingRequests|outgoingRequests),\s*$/m,
    "路由 watch 又依赖了数据表 ⇒ 任何一次刷新都会重跑会话切换（列表选中项会复跳）",
  );
  assert.match(
    layout,
    /sameProfileTarget\(profileTarget\.value, next\)/,
    "资料目标没有「身份不变不换引用」的守卫",
  );

  const profile = readFileSync(join(import.meta.dirname, "..", "components", "FriendProfile.vue"), "utf8");
  assert.match(profile, /const stableLink = useStableValue\(/, "连接信息没有稳定窗口");
  assert.match(profile, /stableMs: 2500/, "连接信息窗口不是 2–3 秒（用户 2026-12-02 拍板）");
  assert.match(profile, /const onlineShown = useStableValue\(/, "在线状态没有抖动抑制");
  assert.match(profile, /urgent: \(value\) => value === true/, "上线没有走立即生效（会慢半拍）");
});

test("数据刷新只更新资料页，不得回拉会话（2026-12-02 列表选中项复跳）", () => {
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  const start = layout.indexOf("数据刷新 → 资料页展示");
  assert.ok(start > 0, "数据刷新那条 watch 找不到（改名就重钉这条）");
  const end = layout.indexOf("深链对象校验", start);
  const block = layout.slice(start, end > start ? end : start + 1200);
  assert.match(
    block,
    /applyProfileTarget\(resolveProfileTarget\(id\)\)/,
    "数据刷新没有更新资料页展示",
  );
  // 行锚定：注释里提到「openConversation」是解释文字，不该把判据点红。
  assert.doesNotMatch(
    block,
    /^\s*(await |void )?chat\.openConversation\(/m,
    "数据刷新那条 watch 又去切会话了 ⇒ 「会话已切、URL 未跟上」的窗口里会被旧 URL 拉回去（选中项复跳）",
  );
});

test("预览失败有 10 秒负缓存，避免群历史缺文件时重试风暴", () => {
  const fp = readFileSync(join(import.meta.dirname, "..", "utils", "filePreview.ts"), "utf8");
  assert.match(fp, /NEGATIVE_TTL_MS/, "filePreview 没有失败负缓存");
  assert.match(fp, /negativeBlocked\(msgId\)/, "loadFilePreview 没先查负缓存");
  assert.match(fp, /markNegative\(msgId\)/, "transient 失败没有被挡住");
  assert.match(fp, /invalidateFilePreview[\s\S]{0,120}dropFilePreview\(msgId\)/,
    "文件落盘失效时必须走统一 drop 入口");
  assert.match(fp, /dropFilePreview[\s\S]{0,200}clearNegative\(msgId\)/,
    "文件落盘失效时没有清负缓存（会把后来到的字节挡住）");
});

test("外链导入导出三条路径都真接线（文件 / 线上 / 导出清理）", () => {
  const links = readFileSync(join(import.meta.dirname, "..", "components", "LinksList.vue"), "utf8");
  const api = readFileSync(join(import.meta.dirname, "..", "api", "index.ts"), "utf8");
  for (const cmd of ["export_external_links", "import_external_links_file", "import_external_links_from_url"]) {
    assert.match(api, new RegExp(`invoke<[^>]*>\\(\"${cmd}\"`), `${cmd} 没在 api 层接线`);
  }
  assert.match(links, /async function exportLinks\(\)/, "LinksList 没有导出动作");
  assert.match(links, /async function importFile\(\)/, "LinksList 没有文件导入动作");
  assert.match(links, /async function importFromUrl\(\)/, "LinksList 没有线上导入动作");
  assert.match(links, /api\.importPickedFile\(/, "移动端 content:// 没有先落地");
  assert.match(links, /cleanupExternalLinksExport/, "导出临时文件没有清理");
});

test("外链入口都有可见文案，且新增/编辑与导入各自一个弹窗（导入不混进新增/编辑）", () => {
  const links = readFileSync(join(import.meta.dirname, "..", "components", "LinksList.vue"), "utf8");
  // 可见文案 = 模板文本节点，而不只是 title/aria-label（否则又退回"看图标猜功能"）。
  const visibleText = (key: string) =>
    new RegExp(`\\{\\{\\s*t\\(\\s*["']${key.replaceAll(".", "\\.")}["']\\s*\\)\\s*\\}\\}`).test(links);
  for (const key of ["links.add", "links.import", "links.export"]) {
    assert.ok(visibleText(key), `${key} 没有渲染成可见文案（又退回只有图标/title 的按钮了）`);
  }
  const blockOf = (open: string) => {
    const start = links.indexOf(`:open="${open}"`);
    assert.ok(start >= 0, `找不到 ${open} 弹窗`);
    const end = links.indexOf("</BaseModal>", start);
    assert.ok(end > start, `${open} 弹窗没有闭合标签`);
    return links.slice(start, end);
  };
  const edit = blockOf("dialogOpen");
  const imp = blockOf("importOpen");
  assert.match(edit, /draft\.name/, "dialogOpen 切块没切到表单内容 ⇒ 下面的缺席断言在测空串");
  assert.match(imp, /importFile/, "导入弹窗没有文件导入动作");
  assert.match(imp, /importFromUrl/, "导入弹窗没有网址导入动作");
  assert.doesNotMatch(edit, /importFile|importFromUrl/, "新增/编辑弹窗里又混进了导入动作");
  assert.doesNotMatch(edit, /exportLinks/, "备份动作不该塞进新增/编辑弹窗");
});

test("确认型表单支持回车：建群、群公告、任务草稿各自接到保存动作", () => {
  // 单行输入用裸 Enter；textarea 的裸 Enter 属于换行，所以用 ⌘/Ctrl+Enter 提交。
  const read = (p: string) => readFileSync(join(import.meta.dirname, "..", "components", p), "utf8");
  const create = read("GroupCreateModal.vue");
  assert.match(create, /@keydown\.enter="ime\.enter\(create, \$event\)"/,
    "建群名称回车没有接到 create（或没把 $event 传进去）");
  const member = read("GroupMemberPanel.vue");
  for (const mod of ["meta", "ctrl"]) {
    assert.match(member, new RegExp(`@keydown\\.${mod}\\.enter\\.prevent="ime\\.enter\\(publishAnnouncement, \\$event\\)"`),
      `群公告 textarea 的 ${mod}+Enter 没有接到发布（或没把 $event 传进去）`);
  }
  const tasks = read("GroupTasksBoard.vue");
  assert.match(tasks, /@keydown\.enter="ime\.enter\(saveDraft, \$event\)"/,
    "任务自定义类型回车没有接到保存（或没把 $event 传进去）");
  for (const mod of ["meta", "ctrl"]) {
    assert.match(tasks, new RegExp(`@keydown\\.${mod}\\.enter\\.prevent="ime\\.enter\\(saveDraft, \\$event\\)"`),
      `任务描述 textarea 的 ${mod}+Enter 没有接到保存（或没把 $event 传进去）`);
  }
});

test("气泡尖角：位置只有 style.css 那一个家，五处挂尖角的气泡全查", () => {
  // 用户 2026-10-23 截图点名代码气泡：它的尾巴还钉在卡片**底栏**上，跟头像完全错开 ——
  // 根因是组件里又写了一遍 `.bubble-tail { top: auto; bottom: 12px }`。位置一旦有第二个家，
  // 全局那条「对准头像中心」就管不到它，所以这条钉的是「只许有一个家」，不是「某个文件对」。
  const SECOND_HOME = /\.bubble-tail[^{]*\{[^}]*\b(?:top|bottom)\s*:/;
  const files = walk691(srcDir691).filter((f) => f.endsWith(".vue"));
  const hosts = [];
  const secondHomes = [];
  for (const f of files) {
    const src = code691(readFileSync(f, "utf8"));
    // 位置的家：**扫全部 .vue**（不是只看挂了 class 的那几个）—— 组件里只要再钉一次
    // `top`/`bottom`，不管它还画不画尾巴，都算开了第二个家（代码气泡那一格就是这么来的）。
    if (SECOND_HOME.test(src)) secondHomes.push(rel692(f));
    if (!/class="bubble-tail"/.test(readFileSync(f, "utf8"))) continue;
    hosts.push(rel692(f));
    assert.match(src, /class="bubble-tail" :class="mine \? 'tail-mine' : 'tail-other'"/,
      `${rel692(f)} 的尖角没有按 mine 分方向（左右两列会各指错一边）`);
  }
  // 形状的家只有一个（BubbleTail.vue）；五个气泡组件必须**引用**它而不是各画一份。
  // 这两件事分开数：前者防"第二个形状"，后者防"某个气泡漏了尾巴"。
  assert.deepEqual(hosts, ["components/message/BubbleTail.vue"],
    "挂 class=bubble-tail 的文件不是唯一那个组件：" + hosts.join(","));
  const tailUsers = ["components/message/MessageTextBubble.vue", "components/message/MessageCodeBubble.vue",
    "components/message/MessageFileBubble.vue", "components/message/MergeCard.vue",
    "components/TodoCardBubble.vue"]
    .filter((rel) => /<BubbleTail\b/.test(readFileSync(join(srcDir691, rel), "utf8")));
  assert.equal(tailUsers.length, 5, "有气泡组件没有引用 BubbleTail：" + tailUsers.join(","));
  // 群聊不显示尾巴：五处都必须带 v-if="tail"，开关由 MessageItem 按 isGroup 给。
  for (const rel of tailUsers) {
    const src = readFileSync(join(srcDir691, rel), "utf8");
    assert.match(src, /<BubbleTail v-if="tail"/, `${rel} 的尾巴没有 tail 开关（群聊会漏出尾巴）`);
  }
  assert.deepEqual(secondHomes, [], "这些组件又给 .bubble-tail 钉了一次 top/bottom ⇒ " + secondHomes.join(", "));
  // 正控：被删掉的那种形状必须认得出来（认不出 ⇒ 上面那条缺席断言在测空气）
  assert.ok(SECOND_HOME.test(".bubble-tail { top: auto; bottom: 12px; }"),
    "签名认不出「组件里再钉一次位置」⇒ 这一格在测空气");
  // 反控：只补颜色的那一档（代码气泡按 toolbar 混色）不算第二个家
  assert.ok(!SECOND_HOME.test(".bubble-tail.tail-mine { border-left-color: red; }"),
    "只改颜色的规则被误判成第二个家");
  // 唯一那一家还在，而且带 --bubble-tail-offset，并用 max(0px, …) 夹住（缺了 offset，群聊那行
  // 昵称会把尖角顶歪；少了 max，群聊尖角会有一半露到气泡上面 —— 用户 2026-10-23 两轮反馈）；
  // 末尾那 -1px 是让叶形的起笔点落在气泡**外框**上（描边才接得上气泡自己的边框）。
  const css = readFileSync(join(srcDir691, "style.css"), "utf8");
  // 2026-10-24：尾巴挂在气泡**左下/右下角、贴底边**，尖朝外，不再向下伸。
  // 这里钉的是新口径：底边与气泡底边齐（bottom: 0），盒子向气泡外侧伸出 10px。
  assert.match(css,
    /\.bubble-tail\s*\{[\s\S]{0,600}?bottom:\s*0;/,
    "style.css 里那条尾巴定位不在了（或被改回顶边/写死到别处）");
  assert.match(css,
    /\.tail-other\s*\{\s*left:\s*-10px/,
    "对方气泡的尾巴横向位置不在了（盒子必须伸出气泡左边缘 10px）");
  assert.match(css,
    /\.tail-mine\s*\{[\s\S]{0,120}?transform:\s*scaleX\(-1\)/,
    "自己的尾巴必须靠镜像复用同一份形状（两条路径迟早会漂）");

  // 用户 2026-10-23（第二次）：「气泡有边框、尾巴没有 ⇒ 接缝对不上；上边不丝滑」。
  // 现在尾巴是 **SVG 叶形 + 1px 描边**：填充盖住气泡那段边框，描边把轮廓接成一条线。
  // 退回实心块（没有 .tail-line）时这条会红 —— 那正是会露出接缝的形状。
  assert.match(css, /\.bubble-tail \.tail-fill\s*\{[^}]*fill:\s*var\(--bubble-tail-fill, var\(--bubble-bg\)\)/,
    "尾巴的填充层必须走 --bubble-tail-fill（默认气泡底色）");
  assert.match(css, /\.bubble-tail \.tail-line\s*\{[^}]*stroke:\s*currentColor/,
    "尾巴必须有一层描边（stroke: currentColor）—— 否则与气泡边框接不上");
  assert.match(css, /\.bubble-tail\s*\{[^}]*color:\s*var\(--bubble-line/,
    "描边色必须取 --bubble-line（气泡自己的边框色）");
  const displaySrc = readFileSync(join(srcDir691, "composables", "useMessageDisplay.ts"), "utf8");
  assert.match(displaySrc, /"--bubble-line":\s*mine\.value \? "transparent" : "var\(--gosslan-border\)"/,
    "文本气泡没有把 --bubble-line 交给尾巴（自己的消息应为 transparent）");
  assert.match(displaySrc,
    /const line = mineCard \? "transparent" : "var\(--gosslan-card-line\)"/,
    "卡片气泡没有把 --bubble-line 交给尾巴（自己的卡片应为透明边、对方取卡片线）");
  assert.match(displaySrc, /"--bubble-line": line,/,
    "卡片气泡的 --bubble-line 没有真的进到样式对象");
});

/**
 * 图片预览左右切换键的定位（用户 2026-10-23：「按靠上的地方会把图关掉」「点击反馈向下移太夸张」）。
 *
 * 根因不是按钮写错了值，而是**两条 `transform` 抢同一条声明**：Tailwind 的
 * `-translate-y-1/2`（一条类 = 特异度 0,1,0）与全局按压规则
 * `:where(button…):active { transform: scale(.97) }`（`:where` 记 0，`:active` 记 0,1,0）
 * 同特异度，而全局那条在 style.css 里位于 `@tailwind utilities` 之后 ⇒ 按下瞬间
 * `-translate-y-1/2` 被整个顶掉，按钮下移 22px（半个 h-11）。按在顶部时 pointerup 已落到
 * 遮罩上，click 派发到共同祖先（遮罩）⇒ 顺带关窗。
 *
 * 判据不是"某行有某个类"，而是：两颗切换键的 class 里**不许**出现定位 translate，
 * 定位必须在外层元素上（这样按钮只负责 `active:scale-95` 的缩小反馈）。
 */
test("图片预览切换键：定位 translate 不许挂在按钮上，也不许自挂按压缩放", () => {
  const file = readFileSync(
    join(import.meta.dirname, "..", "components", "message", "ImageLightbox.vue"),
    "utf8",
  );
  const template = file.slice(file.indexOf("<template>"));
  /** 同一把尺子：挑出带 `h-11`（切换键尺寸）的 <button> 块。 */
  const navButtons = (src: string) =>
    [...src.matchAll(/<button\b[\s\S]*?<\/button>/g)]
      .map((m) => m[0])
      .filter((b) => /class="[^"]*\bh-11\b[^"]*"/.test(b));

  const navs = navButtons(template);
  assert.equal(navs.length, 2, `切换键现数 ${navs.length} 颗（必须恰好两颗：上一张 / 下一张）`);
  for (const b of navs) {
    assert.doesNotMatch(b, /(?:^|\s)-translate-[xy]-1\/2/,
      "切换键自己带了定位 translate —— 按下时全局 `button:active` 的 scale 会顶掉它，按钮整体下移");
    // 仓库统一按压是全局 `:where(button):active { transform: scale(.97) }`，
    // 且 reduce 档会把它关掉。组件自挂 `active:scale-*`（0,2,0）会压过 reduce 的
    // `transform: none`（0,1,0）⇒ 减弱动态效果的用户仍会看到缩放（用户 2026-10-23 审查点名）。
    assert.doesNotMatch(b, /active:scale-/,
      "切换键自挂了按压缩放 —— 它会绕过全局 press 与 prefers-reduced-motion 的关闭");
  }
  // 定位挪到外层：否则按钮不居中了
  assert.match(template, /class="absolute (?:left|right)-4 top-1\/2 z-10 -translate-y-1\/2"/,
    "居中定位没有落在按钮的外层元素上（按钮会掉到基线附近）");
  // 遮罩关窗的按下源守卫：在控件上按下的手势不许被当成"点了遮罩"
  assert.match(file, /@pointerdown="onShadePointerDown"/, "遮罩没有记录按下源");
  assert.match(file, /@click="onShadeClick"/, "遮罩仍直接 emit close（没有走按下源守卫）");
  assert.match(file, /if \(e\.target !== lastPointerDownTarget\) return;/,
    "遮罩点击没有核对按下源（click 落到遮罩就会关窗）");
  assert.match(file, /closest\("button, a, input, textarea, select, \[role='button'\]"\)/,
    "遮罩没有显式排除控件（将来漏了 .stop 的控件会被当成遮罩关闭）");
  // 正控：旧形状（定位写在按钮上 / 自挂按压缩放）必须被同一把尺子认出来，否则上面的缺席断言在测空气
  const legacy = '<button class="absolute left-4 top-1/2 z-10 flex h-11 w-11 -translate-y-1/2 items-center justify-center">x</button>';
  const old = navButtons(legacy);
  assert.equal(old.length, 1, "正控没认出旧形状（h-11 选择器漂了）");
  assert.match(old[0], /(?:^|\s)-translate-[xy]-1\/2/, "正控没认出旧形状的定位 translate");
  const legacyScale = '<button class="flex h-11 w-11 active:scale-95">x</button>';
  const scaled = navButtons(legacyScale);
  assert.equal(scaled.length, 1, "正控没认出带按压缩放的切换键");
  assert.match(scaled[0], /active:scale-/, "正控没认出组件自挂的按压缩放");
});

/**
 * 触屏选字契约（用户 2026-10-23：「移动端必须保留系统原生的选中文字与复制菜单」）。
 *
 * 只有 `[data-msg-col]` 里的 `.gosslan-selectable`（正文）可以原生选字；
 * 昵称/引用块/卡片/内边距都不可选 ⇒ 长按这些区域才归自定义消息面板。
 * 如果退回"整个气泡不可选"的老写法，长按正文就再也进不了系统选区 —— 这正是用户报的那条。
 */
test("触屏选字契约：正文默认不选字、长按先弹面板；「选择文字」才开放原生选字", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8");
  const anchor = css.indexOf("触屏：正文默认不选字");
  assert.ok(anchor > 0, "找不到触屏选字契约那段注释（style.css 结构变了？）");
  const block = css.slice(anchor, anchor + 1600);
  assert.match(block, /@media \(pointer: coarse\)/, "契约没有落在 pointer: coarse 里");
  assert.match(block, /\[data-msg-col\]\s*\{[\s\S]{0,140}?user-select:\s*none/,
    "消息内容列没有关闭原生选字 ⇒ 长按昵称/卡片会同时拉系统选区与自定义面板");
  // 2026-11-07 口径：正文层与气泡根都必须压住（否则长按文字被 WebView 接管，面板不弹）。
  assert.match(block,
    /\[data-msg-col\] \.gosslan-bubble-text,\s*\[data-msg-col\] \.gosslan-selectable\s*\{[\s\S]{0,160}?user-select:\s*none/,
    "正文层没有重新压住 user-select:none ⇒ 安卓长按文字又只剩系统选字、自定义面板不弹");
  assert.match(block,
    /\.gosslan-selecting[\s\S]{0,200}?user-select:\s*text[\s\S]{0,120}?-webkit-touch-callout:\s*default/,
    "「选择文字」模式没有开放 user-select:text + touch-callout:default ⇒ 面板进入后仍然选不了字");
  // 反例自证：把「正文默认开放」的旧写法喂给匹配器必须被咬住 —— 否则上面的判据可能在测 air。
  const legacy = "[data-msg-col] .gosslan-selectable { user-select: text; -webkit-touch-callout: default; }";
  assert.match(legacy, /user-select:\s*text[\s\S]{0,120}?-webkit-touch-callout:\s*default/,
    "反例自证失效：旧契约的签名没认出来");
  assert.doesNotMatch(block,
    /\[data-msg-col\] \.gosslan-selectable\s*\{[^}]*?user-select:\s*text/,
    "正文层又回到默认可原生选字 ⇒ 长按文字不再弹面板（用户报的那条）");
});

test("收藏列表是普通一级 tab，底栏显示条件不再为收藏开特例", () => {
  const routes = readFileSync(join(import.meta.dirname, "..", "router", "mainRoutes.ts"), "utf8");
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(routes, /path: "\/favorites",[\s\S]{0,180}meta: \{ pane: "list", tab: "favorites", depth: 0 \}/,
    "/favorites 没有回到 list 一级 tab");
  assert.ok(!/mobileView\.value === "list" \|\| favoritesOpen\.value/.test(layout),
    "底栏显示条件又给收藏开了特例（收藏列表挡不住其它 tab 的根因）");
  assert.match(layout, /\(mobileView\.value === "list" \|\| navState\.value === "me"\)/,
    "一级 tab 的底栏条件必须只认 pane/me");
});

// ---------------- 加载旋转唯一入口 ----------------
//
// reduce 档下全局 `animation-iteration-count: 1` 会把所有 animate-spin 冻成静止帧
// （"加载中"与"卡死"不可区分）。旋转收敛到 `ui/Spinner.vue` 的 `.spinner-icon`，
// 其它组件不许再自己写 animate-spin。
test("加载旋转只许在 Spinner.vue（全仓不得再出现 animate-spin 类）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const offenders = listVue692(srcDir)
    .filter((f) => !f.endsWith("components/ui/Spinner.vue"))
    .filter((f) => {
      const code = stripCommentsForTokens(readFileSync(f, "utf8"));
      return /(?:^|\s)class="[^"]*\banimate-spin\b/.test(code) || /:class="[^"]*animate-spin/.test(code);
    })
    .map((f) => f.slice(srcDir.length + 1).replaceAll("\\", "/"));
  assert.deepEqual(offenders, [], `以下文件又自己写 animate-spin：\n${offenders.join("\n")}`);
  const spinner = readFileSync(join(srcDir, "components", "ui", "Spinner.vue"), "utf8");
  assert.match(spinner, /spinner-icon/, "Spinner 没有唯一的旋转类");
  assert.ok(/(?:^|\s)class="[^"]*\banimate-spin\b/.test('<div class="x animate-spin">'), "扫描正则没匹配上合成针 ⇒ 判据空转");
  assert.ok(!stripCommentsForTokens(`// animate-spin\nconst x = 1;`).includes("animate-spin"), "注释不算作用点");
  console.log(`· 加载旋转：扫 ${listVue692(srcDir).length} 份 .vue，animate-spin 0 处（唯一入口 Spinner.vue）`);
});

// ---------------- 收藏详情 / 搜索返回 / 我的子页路径 ----------------
//
// 2026-10-22 路由审计发现的三类"路由表说有、实际没接"：
// ① `/favorites/:favId` 是死路由（点收藏只改内部 ref）；
// ② 搜索既是 route 又让 BaseModal 压一条返回层（Android 返回可能退两次）；
// ③ 「我的」子页路径不统一（/profile、/links 与 /me/settings 混用）。
test("收藏详情必须走 /favorites/:favId（不是死路由）", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "components", "FavoritePanel.vue"), "utf8");
  assert.match(src, /params:\s*\{\s*favId:/, "选中收藏没有 push 到 /favorites/:favId");
  assert.match(src, /route\.params\.favId/, "收藏详情没有从路由参数恢复选中项");
  assert.match(src, /route\?\.name === "favorite"/, "详情返回没有识别 favorite 路由");
  assert.match(src, /router\.back\(\)/, "详情返回没有走路由历史");
});

test("搜索模态在路由驱动时不重复压返回层", () => {
  const base = readFileSync(join(import.meta.dirname, "..", "components", "BaseModal.vue"), "utf8");
  assert.match(base, /backLayer\?: boolean/, "BaseModal 没有 backLayer 开关");
  assert.match(base, /if \(props\.backLayer\)/, "BaseModal 仍无条件压返回层");
  const search = readFileSync(
    join(import.meta.dirname, "..", "components", "search", "ChatSearchDialog.vue"), "utf8");
  assert.match(search, /:back-layer="!props\.routeDriven"/, "搜索没有把 routeDriven 传给 BaseModal");
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(layout, /<ChatSearchDialog[\s\S]*?route-driven/, "主窗口没有把搜索标成路由驱动");
});

test("移动端「我的」子页统一在 /me/*（路径不许回退成顶层）", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "router", "mainRoutes.ts"), "utf8");
  for (const path of ["/me/profile", "/me/links", "/me/settings", "/me/logs"]) {
    assert.ok(src.includes(`path: "${path}"`), `路由表缺少 ${path}`);
  }
  // 顶层旧路径只允许作为兼容 redirect 存在，不能再挂 name（否则页面身份分叉）。
  assert.ok(!/path: "\/profile",\s*\n\s*name: "profile"/.test(src), "/profile 又变回正式页面了");
  assert.match(src, /path: "\/profile", redirect: "\/me\/profile"/, "旧 /profile 深链没有兼容落点");
  assert.match(src, /path: "\/logs", redirect: "\/me\/logs"/, "旧 /logs 深链没有兼容落点");
  assert.ok(!/path: "\/links",\s*\n\s*name: "me-links"/.test(src), "me-links 没有下沉到 /me/links");
});

test("路由驱动的日志页/链接页不再重复压返回层", () => {
  const logs = readFileSync(join(import.meta.dirname, "..", "components", "LogViewer.vue"), "utf8");
  assert.match(logs, /routeDriven\?: boolean/, "LogViewer 没有 routeDriven 开关");
  assert.match(logs, /if \(!props\.standalone && !props\.routeDriven\)/, "LogViewer 仍无条件压返回层");
  const links = readFileSync(join(import.meta.dirname, "..", "components", "LinksList.vue"), "utf8");
  assert.match(links, /routeDriven\?: boolean/, "LinksList 没有 routeDriven 开关");
  assert.match(links, /if \(!props\.routeDriven\)/, "LinksList 仍无条件压返回层");
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(layout, /<LogViewer[^>]*route-driven/, "主窗口没有把日志页标成路由驱动");
  assert.match(layout, /<LinksList[^>]*route-driven/, "主窗口没有把链接页标成路由驱动");
});

test("搜索关键词参与 URL，且外部前进后退能回灌输入框", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "search", "ChatSearchDialog.vue"), "utf8");
  assert.match(src, /function syncKeywordToRoute\(\)/, "搜索没有把关键词写回 URL 的单一出口");
  assert.match(src, /replaceSearchQuery\(router, query\)/, "搜索写 URL 没有走 replace（会堆历史）");
  assert.match(src, /watch\(\s*\(\) => props\.initialKeyword/, "外部 URL 变化没有回灌搜索框");
  assert.match(src, /if \(!props\.routeDriven\) emit\("close"\);/, "命中跳转在路由驱动时仍会并发关闭（双退）");
});

test("移动端 tab 切换不堆历史，深链无上一跳时用 replace 落安全目标", () => {
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(layout, /void replaceRoute\(router, routeForTab\(nav\)\)/, "tab 切换仍在 push（返回键会在 tab 间倒带）");
  assert.match(layout, /goBackOr\(router, fallback\)/, "goBack 无历史时仍 push（会形成返回循环）");
  assert.match(layout, /function openMobileLinks\(\)[\s\S]{0,240}pushRoute\(router, \{ name: "me-links" \}\)/, "移动端链接下钻没有 push（返回回不到「我的」）");
  assert.match(layout, /@click="openMobileLinks"/, "「我的 → 链接」没有走下钻入口");
  assert.match(layout, /if \(name === "links"\) void replaceRoute\(router, \{ name: "me-links" \}\)/, "移动端 /links 没有归一");
  assert.match(layout, /openSettings\(\);\s*\n\s*void replaceRoute\(router, \{ name: "chats" \}\)/, "桌面设置深链没有映射成窗口动作");
  assert.match(layout, /openLogs\(\);\s*\n\s*void replaceRoute\(router, \{ name: "chats" \}\)/, "桌面日志深链没有映射成窗口动作");
});

test("无效路径参数有明确回退（不是 UI 空态挂着错 URL）", () => {
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.match(layout, /function isKnownConversation\(/, "会话深链没有存在性判据");
  assert.match(layout, /if \(!chat\.initialized\) return;/, "会话深链在首轮数据前就判/开");
  assert.match(layout, /if \(!chat\.friendsLoaded \|\| !chat\.groupsLoaded\) return;/, "资料表失败时仍把深链判成不存在");
  assert.match(layout, /const canJudge =/, "会话深链没有“两表都成功读过”的判据");
  assert.match(layout, /chat\.conversationsLoaded && chat\.groupsLoaded/, "群深链没有要求会话+群表");
  assert.match(layout, /chat\.conversationsLoaded && chat\.friendsLoaded/, "单聊深链没有要求会话+好友表");
  assert.match(layout, /if \(current && current !== convId\) return;/, "后台 activeConv 变化会覆盖当前会话 URL");
  // 好友那一档按**分支块**取，不按字符距离：往这一档里加一句解释就把距离窗口撑破（4965 行旧形状
  // 实测红过一次），距离窗口是贴形状的锚点、注释一变就假红。切到下一档的判断为止，
  // 判据仍然绑在 friend 分支上，不会误认另一档的 replace。
  const friendAt = layout.indexOf('if (name === "friend")');
  const nextAt = layout.indexOf('if (name !== "conversation")', friendAt);
  assert.ok(friendAt > 0 && nextAt > friendAt, "锚点缺失：好友深链校验分支或下一档的判断被改名");
  const friendBranch = layout.slice(friendAt, nextAt);
  assert.match(friendBranch, /(?:replaceRoute\(router, |router\.replace\()\{ name: "contacts" \}\)/, "无效好友没有回通讯录");
  // 「自己」不是自己的好友，但它是**合法**的资料页对象（用户 2026-10-23：点联系人里自己那行
  // 被弹回通讯录并提示"内容不存在"）。这一档与会话那一档必须同一个口径。
  assert.match(friendBranch, /resolveProfileTarget\(id\)/, "好友/非好友深链没有走统一对象解析");
  assert.match(layout, /if \(id === app\.device\?\.device_id\) return true;/, "会话存在性判据不再认自聊 id");
  const fav = readFileSync(join(import.meta.dirname, "..", "components", "FavoritePanel.vue"), "utf8");
  assert.match(fav, /loadedOnce/, "收藏无效参数判据没有等待首轮读取");
  assert.match(fav, /t\("favorite\.notFound"\)[\s\S]{0,120}(?:replaceRoute\(router, |router\.replace\()\{ name: "favorites" \}\)/, "无效 favId 没有回列表");
  const settings = readFileSync(join(import.meta.dirname, "..", "components", "SettingsPanel.vue"), "utf8");
  assert.match(settings, /resolveMobileSectionKey/, "未知设置分区没有走统一解析器");
  assert.match(
    settings,
    /!res\.aliased && !res\.fallback[\s\S]{0,240}settings\.toast\.sectionFallback[\s\S]{0,160}(?:replaceRoute\(router, |router\.replace\()\{ name: "settings-section", params: \{ key: res\.key \} \}\)/,
    "未知设置分区没有归一到真实落点并提示",
  );
});

// ---------------- 自动更新接线（Tauri Updater + GitHub Releases） ----------------
//
// 守“看起来有更新入口、实际没有任何东西被接上”的形状：配置/公钥、Rust 插件与命令、
// 主窗口只调度一次、状态机单飞、取消不是假 loading、UI 不绕过用户确认、发布链带签名与清单。
test("自动更新：端点/公钥/插件/命令/单飞/取消/发布链都真的接在源码上", () => {
  const root = join(import.meta.dirname, "..");
  const repo = join(root, "..");
  const conf = JSON.parse(readFileSync(join(repo, "src-tauri", "tauri.conf.json"), "utf8"));
  // 端点契约（2026-11-07 起）：Gitee 镜像优先（国内可达），GitHub Releases 兜底；
  // 两条都必须指向 latest.json 清单。用**整表相等**而不是"包含"：多挂一个来路不明的源、
  // 或者把顺序调成 GitHub 优先，都会在这里判红。
  assert.deepEqual(
    conf.plugins?.updater?.endpoints,
    [
      "https://gitee.com/fwdq/gosslan-releases/raw/master/updates/latest.json",
      "https://github.com/wenzo001/gosslan/releases/latest/download/latest.json",
    ],
    "更新端点必须只有 Gitee 镜像 + GitHub Releases 两条 latest.json（顺序不参与快慢裁决）",
  );
  const pubkey = String(conf.plugins?.updater?.pubkey ?? "");
  assert.ok(pubkey.length > 80, "pubkey 不能为空/占位");
  assert.doesNotMatch(pubkey, /secret key|PRIVATE KEY/i, "配置里绝不能出现私钥");

  const overlay = JSON.parse(readFileSync(join(repo, "src-tauri", "tauri.updater.conf.json"), "utf8"));
  assert.equal(overlay.bundle?.createUpdaterArtifacts, true, "tag 构建必须开启 updater 产物");

  const lib = readFileSync(join(repo, "src-tauri", "src", "lib.rs"), "utf8");
  assert.match(lib, /tauri_plugin_updater::Builder::new\(\)\.build\(\)/, "Rust 桌面端没有注册 updater 插件");
  assert.match(lib, /commands::updater_download/, "下载命令没有注册");
  assert.match(lib, /commands::updater_cancel/, "取消命令没有注册");

  const service = readFileSync(join(root, "updater", "service.ts"), "utf8");
  assert.match(service, /let checkInFlight/, "检查必须单飞");
  assert.match(service, /let downloadInFlight/, "下载必须单飞");
  assert.match(service, /withTimeout/, "检查必须有硬超时");
  assert.match(service, /UPDATER_CANCELLED/, "取消必须有明确的结局");
  assert.doesNotMatch(service, /setInterval/, "更新不允许高频轮询");

  const ui = readFileSync(join(root, "components", "settings", "UpdatePanel.vue"), "utf8");
  assert.doesNotMatch(ui, /\binvoke\s*\(/, "UI 不许绕过 service 直接调 IPC");
  assert.doesNotMatch(ui, /\brelaunch\b/, "UI 不许绕过用户确认直接重启");
  assert.match(ui, /confirming = true/, "安装必须先经过确认");
  assert.match(ui, /role="progressbar"/, "下载必须有 progressbar 语义");
  // 2026-11-08 用户直报：点了确认弹窗立刻消失，中间那段没反馈。
  // 现在必须 busy 留在框里，且**不许**再出现「先关框再 emit」的写法。
  assert.doesNotMatch(ui, /confirming = false;\s*emit\('install'\)/, "确认键不许先关框再安装");
  assert.match(ui, /:busy="confirmBusy"/, "确认后必须保持 loading 状态而不是关框");
  assert.match(ui, /phase === "installing"/, "只有进入 installing（重启前一刻）才关框");
  assert.match(ui, /role="alert"/, "安装失败的原因要留在弹窗里可读");

  const androidUi = readFileSync(join(root, "components", "settings", "AndroidUpdatePanel.vue"), "utf8");
  assert.match(androidUi, /:busy="busy"/, "安卓确认后同样保持 loading");
  assert.doesNotMatch(androidUi, /phase === "failed" \|\| props\.state\.phase === "installed"/,
    "安卓失败时不许把弹窗直接关掉（要留在框里给可读原因）");
  assert.match(androidUi, /state\.phase === 'failed' \? t\('common\.close'\)/, "安卓失败后确认键切成「关闭」");
  assert.match(androidUi, /role="alert"/, "安卓失败原因要留在弹窗里可读");

  const entry = readFileSync(join(root, "entries", "main.ts"), "utf8");
  assert.equal((entry.match(/scheduleAutoUpdateCheck\(updater\)/g) ?? []).length, 1, "启动检查必须只在主入口调度一次");
  assert.doesNotMatch(entry, /setInterval/, "启动检查不许高频轮询");
  const schedule = readFileSync(join(root, "updater", "schedule.ts"), "utf8");
  assert.match(schedule, /setTimeout\(\(\) => void run\(false\)/, "自动检查必须递归调度，不能只启动一次");
  assert.match(schedule, /lastCheckReachable\(\) === false \? offlineIntervalMs : onlineIntervalMs/, "公网与离线必须使用不同退避");
  assert.match(schedule, /window\.addEventListener\("focus", onWake\)/, "回到主窗口必须补查");
  assert.match(schedule, /window\.addEventListener\("online", onWake\)/, "网络恢复必须补查");
  assert.doesNotMatch(schedule, /setInterval/, "低频递归检查也不许换成高频轮询");
  const rail = readFileSync(join(root, "components", "NavRail.vue"), "utf8");
  assert.match(rail, /watch\(\s*\(\) => chat\.updaterStatus/, "主窗口必须同步设置窗发现的更新");
  assert.match(rail, /api\.updaterStatus\(\)/, "主窗口首次挂载必须补拉后端更新快照");
  assert.match(rail, /storageSet\("gosslan:settings-section", "about"\)/, "左下角更新入口必须直达关于/更新设置页");

  const workflows = ["build-macos.yml", "build.yml"]
    .map((f) => readFileSync(join(repo, ".github", "workflows", f), "utf8"))
    .join("\n");
  assert.ok((workflows.match(/TAURI_SIGNING_PRIVATE_KEY/g) ?? []).length >= 2,
    "macOS 与 Windows tag 构建都必须从 Secrets 注入签名私钥");
  assert.match(workflows, /tauri\.updater\.conf\.json/, "tag 构建必须使用 updater 配置");
  assert.match(workflows, /\.app\.tar\.gz/, "macOS updater 产物没有被上传");
  assert.match(workflows, /\.sig/, "签名文件没有被上传");

  const finalizer = readFileSync(join(repo, ".github", "workflows", "updater-manifest.yml"), "utf8");
  assert.match(finalizer, /latest\.json/, "没有生成 latest.json 的 workflow");
  assert.match(finalizer, /curl -fsSL/, "清单发布后必须做公开 URL 校验");
  assert.ok(existsSync(join(repo, "scripts", "updater-manifest.mjs")), "缺少清单生成器");
});

/**
 * 更新来源的两份真源必须对账：配置文件是端点顺序的唯一权威，
 * Rust 里为了「按源只挂一个端点」又需要两个常量。只改一边会让客户端检查的
 * 清单与配置声明的平台对不上（同源校验会反过来把正常更新全挡下）。
 */
test("更新来源：Rust 端点常量与 tauri.conf.json 逐字一致（不许只改一边）", () => {
  const root = join(import.meta.dirname, "..");
  const repo = join(root, "..");
  const conf = JSON.parse(readFileSync(join(repo, "src-tauri", "tauri.conf.json"), "utf8"));
  const rust = readFileSync(join(repo, "src-tauri", "src", "commands", "updater.rs"), "utf8");
  const endpoints: string[] = conf.plugins?.updater?.endpoints ?? [];
  assert.equal(endpoints.length, 2, "配置里的端点形状变了 ⇒ 本判据要跟着改");
  const constOf = (name: string): string => {
    const hit = rust.match(new RegExp(`pub const ${name}: &str =\\s*\\n?\\s*"([^"]+)"`));
    assert.ok(hit, `Rust 里找不到 ${name} ⇒ 来源常量搬家了`);
    return hit[1];
  };
  assert.equal(constOf("UPDATE_ENDPOINT_GITEE"), endpoints[0], "Gitee 端点两边不一致");
  assert.equal(constOf("UPDATE_ENDPOINT_GITHUB"), endpoints[1], "GitHub 端点两边不一致");
  assert.notEqual(
    constOf("UPDATE_ENDPOINT_GITEE"),
    `${endpoints[0]}/broken`,
    "正控：常量解析器必须能分辨被改坏的值",
  );
});

/** 切源是一整条链路：按钮 → 事件 → 状态机 → 适配器 → 门面 → Rust 命令。断在中段界面就是死键。 */
test("更新来源：切源命令从界面一路接到后端（链路不许断在中段）", () => {
  const root = join(import.meta.dirname, "..");
  const read = (p: string) => readFileSync(join(root, p), "utf8");
  assert.match(
    read("components/settings/UpdatePanel.vue"),
    /emit\('switch-source', src\)/,
    "设置页没有可点的换源入口",
  );
  assert.match(
    read("components/settings/AboutSection.vue"),
    /@switch-source="updater\.chooseSource\(\$event\)"/,
    "换源事件没接到 updater 状态机（用户点的要走**记住**那条：落盘 ⇒ 下次默认用它）",
  );
  assert.match(read("updater/service.ts"), /async function switchSource\(/, "状态机缺换源动作");
  assert.match(
    read("updater/service.ts"),
    /async function chooseSource\(/,
    "状态机缺「记住用户选择」这个动作",
  );
  assert.match(
    read("updater/tauriAdapter.ts"),
    /checkSource: \(source\) => api\.updaterCheckSource\(source\)/,
    "适配器没接切源命令",
  );
  assert.match(
    read("updater/tauriAdapter.ts"),
    /setSourcePref: \(source\) => api\.updaterSetSourcePref\(source\)/,
    "适配器没接「记住用户选择」的命令",
  );
  assert.match(
    read("api/index.ts"),
    /"updater_check_source", \{ source \}\)/,
    "门面没真的 invoke 后端命令",
  );
  assert.match(
    read("api/index.ts"),
    /"updater_set_source_pref", \{ source \}\)/,
    "门面没 invoke「记住用户选择」的后端命令",
  );
  // 显式选源必须严格（2026-11-27 用户口径）：下载失败后**不许**自动改查另一家。
  // 换源只能由用户点界面按钮触发（`switchSource` 仍保留给手动换源）。
  const service = read("updater/service.ts");
  assert.equal(
    /switchSource\("gitee"\)/.test(service),
    false,
    "下载失败后不许自动切源：显式选源必须严格按该源查，换源只由用户点按钮触发",
  );
  assert.match(
    read("components/settings/UpdatePanel.vue"),
    /emit\('switch-source', switchTarget\)/,
    "错误态必须给用户「换到另一源」入口，而不是偷偷改源",
  );
});

/**
 * 群任务指派（用户 2026-10-22）：新增/编辑时只显示当前群成员，保存时剔除已退群者。
 * 前端的“当前”来自 `chat.groups`，而 `group_members` 原本只增不减 ⇒ 离线漏收退群帧的
 * 客户端会永久保留旧成员。两条腿都要钉：
 *   ① 看板候选/保存走 `assignableMembers` + `assigneesInGroup`；
 *   ② 群主权威成员表（GroupKey / 群主签名的群消息）到达时**替换**本地集合。
 */
test("群任务指派：候选只取当前成员，权威成员表到达时能收敛旧成员", () => {
  const root = join(import.meta.dirname, "..");
  const board = readFileSync(join(root, "components", "GroupTasksBoard.vue"), "utf8");
  assert.match(board, /v-for="id in assignableMembers"/, "指派候选必须遍历当前成员，不许遍历原始群成员数组");
  assert.doesNotMatch(board, /v-for="id in group\?\.members/, "旧形状会把已退群成员继续列出来");
  assert.match(board, /void chat\.refreshGroups\(\)/, "打开看板时要拉一次最新群资料");
  assert.ok((board.match(/assigneesInGroup\(/g) ?? []).length >= 3, "开始编辑/保存/认领三处都要收敛指派");

  const transport = readFileSync(join(root, "..", "src-tauri", "src", "network", "transport.rs"), "utf8");
  assert.match(transport, /db::apply_group_key_snapshot\(/,
    "GroupKey 必须走单一群快照事务，接到权威成员表后整体替换");
  const groups = readFileSync(join(root, "..", "src-tauri", "src", "db", "groups.rs"), "utf8");
  assert.match(groups, /replace_group_members_in_tx\(&tx, group_id, members\)/,
    "群快照事务内必须整体替换成员，否则只增不减");
  const gossip = readFileSync(join(root, "..", "src-tauri", "src", "network", "transport", "gossip.rs"), "utf8");
  assert.match(gossip, /let authoritative_members =/,
    "群 Gossip 信封只有本机群主/管理员的成员表才可整体替换");
  assert.match(gossip, /db::apply_group_gossip_snapshot\(/,
    "群主权威成员表到达后必须走原子快照");
});

// ---------------- 55 主色实底的「填充 + 前景」必须成对（2026-10-24 无障碍实测） ----------------
// 亮色 -active 是压深档（白字过 AA），暗色 -active 是**提亮**档（前景必须换深墨）。
// 所以两类缺陷都是静默的：只写填充（文字继承父级颜色）、或写死 text-white（暗色白字掉到 2 以下）。
// 构建不报错、探针量的是 token 算得对不对（量不到谁在用），只有切到暗色主题才看得见 ⇒ 静态判据盯。

test("55 :: 只写填充 / 写死 white / 裸主色配白字 —— 三种缺陷形状都要报红", () => {
  const cases: [string, string][] = [
    ["只写填充（文字继承父级颜色）", `<template><button class="px-3 bg-[var(--gosslan-primary-active)]">保存</button></template>`],
    ["实底配写死 white（暗色失效）", `<template><span class="bg-[var(--gosslan-primary-active)] text-white">9</span></template>`],
    ["hover 档同样要成对", `<template><div class="data-[state=checked]:bg-[var(--gosslan-primary-hover)]">x</div></template>`],
    // 语义色那一族（2026-10-24）：实底档漏前景 = 与主色族同一形状；状态点档配白字 = 刚修掉的那个缺陷。
    ["橙实底档只写填充", `<template><button class="bg-[var(--gosslan-warning-solid)]">重试</button></template>`],
    ["绿实底档配写死 white", `<template><button class="bg-[var(--gosslan-success-solid)] text-white">已复制</button></template>`],
    ["拿状态点当按钮底（橙 2.20）", `<template><button class="bg-[var(--gosslan-warning)] text-white">逾期</button></template>`],
    ["拿状态点当按钮底（绿 2.54）", `<template><span class="rounded-full bg-[var(--gosslan-success)] text-white text-[11px]">新</span></template>`],
  ];
  for (const [why, src] of cases) {
    assert.equal(findPrimaryFillWithoutOnPrimary(src).length, 1, `${why} ⇒ 必须报红：\n${src}`);
  }

  // 原缺陷形状：中间调主色 + 白字（≈3.5，不达 AA）。报的必须是"这一档不该承载白字"那句，不是成对那句。
  const rawWhite = findPrimaryFillWithoutOnPrimary(
    `<template><button class="bg-[var(--gosslan-primary)] text-white">发送</button></template>`,
  );
  assert.equal(rawWhite.length, 1);
  assert.match(rawWhite[0].message, /都不合格/, "裸主色+白字要走这一句提示");
  // 报的要能指出**是哪一档**：三族共用一个判据，只说"不合格"等于让人回去猜。
  assert.match(rawWhite[0].message, /--gosslan-primary/, "提示里要点名命中的那一档");
  const dotWarn = findPrimaryFillWithoutOnPrimary(
    `<template><button class="bg-[var(--gosslan-warning)] text-white">逾期</button></template>`,
  );
  assert.match(dotWarn[0].message, /--gosslan-warning\)/, "橙那一档要点名橙");
});

test("55 :: 别名同判：bg-primary / bg-primary-active 与 bg-[var(...)] 是同一族", () => {
  // 2026-11-20 实测：这两处漏网全是因为换了写法（Tailwind 色别名），编译后与
  // bg-[var(--gosslan-primary*)] 完全同一个值 ⇒ 判据必须同判，否则等于留后门。
  const aliasRaw = findPrimaryFillWithoutOnPrimary(
    `<template><button class="bg-primary text-white">发消息</button></template>`,
  );
  assert.equal(aliasRaw.length, 1, "Tailwind 别名 bg-primary + text-white 必须报红");
  assert.match(aliasRaw[0].message, /--gosslan-primary/, "别名也要点名到 token，别只说“不合格”");

  const aliasActive = findPrimaryFillWithoutOnPrimary(
    `<template><button class="bg-primary-active text-white">保存</button></template>`,
  );
  assert.equal(aliasActive.length, 1, "别名实底缺配对前景必须报红");
  assert.match(aliasActive[0].message, /on-primary/, "实底档要走“必须配对”那一句");

  // 反向两格：判据不许把正常写法判成缺陷（否则人会去关掉它）
  assert.deepEqual(
    findPrimaryFillWithoutOnPrimary(
      `<template><button class="bg-primary text-[var(--gosslan-on-primary)]">发消息</button></template>`,
    ),
    [],
    "别名 + 配对前景 = 合法",
  );
  assert.deepEqual(
    findPrimaryFillWithoutOnPrimary(`<template><div class="h-1 w-full bg-primary"></div></template>`),
    [],
    "裸主色当进度条 / 色条（无文字）不报 —— 这一档只禁止配白字",
  );
});

test("55 :: 状态点当状态点用（不配白字）必须静默 —— 否则会把 6 处在线点全判成缺陷", () => {
  const dot =
    `<template><span class="h-2 w-2 rounded-full" :class="online ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"></span></template>`;
  assert.deepEqual(findPrimaryFillWithoutOnPrimary(dot), [], "在线/离线点：不写 text-white ⇒ 合法（比值那一维由 tokenContrast 判）");
  // ⚠️ 反向那一格不许松：`*-solid` 与 `-active`/`-hover` 受同一条"必须配对"约束（保守是有意的 ——
  // 判据分不出"这块底上有没有字"，图标 `<Check>` 吃 currentColor 也算承载前景）。
  // 所以**色条**这类无文字实底只能留在 `.ts` 常量里（`utils/todos.ts` 的 TODO_STATUS_BAR 不在 .vue 模板里），
  // 这条边界写在这里，别把它当成"实心档已经能识别是否承载文字"。
  const barInTemplate = `<template><div class="w-0.5 bg-[var(--gosslan-warning-solid)]"></div></template>`;
  assert.equal(findPrimaryFillWithoutOnPrimary(barInTemplate).length, 1,
    "实心档无配对 = 报红（这是已知保守面，不是缺陷；改动这条要连同上面的注释一起改）");
});

test("55 :: 已知边界：三元分支各写一套时本判据看不见（整块粒度），这条不许被当成覆盖", () => {
  // 一支成对、一支只写填充 —— 缺陷真实存在，但判据按"元素整块"取类名，两支混在同一块里 ⇒ 静默。
  // 把它钉成"当前就是静默"是为了：① 不许误以为这族已被穷尽；② 真要收紧时这条会红，逼人来改判据。
  // 这一形状的实际兜底在别处：比值由 tokenContrast 契约判，暗色覆盖由 CDP 探针的 accent 段量。
  const halfPaired =
    `<template><span :class="ok ? 'bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)]' : 'bg-[var(--gosslan-primary-active)]'">n</span></template>`;
  assert.deepEqual(findPrimaryFillWithoutOnPrimary(halfPaired), [], "整块粒度挡不住半成对 —— 已知欠账，别写成已覆盖");
});

test("55 :: 成对写法 / 前景在子树（勾选圈） / 非文字填充 / 注释里的示例 —— 都要静默", () => {
  const paired =
    `<template><button class="bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)]">保存</button></template>`;
  assert.deepEqual(findPrimaryFillWithoutOnPrimary(paired), [], "同标签成对");

  // GroupCreateModal / MessageItem 的真实形状：外圈上底色，里面 `<Check>` 吃 currentColor。
  const childInk =
    `<template><div class="bg-[var(--gosslan-primary-active)]"><Check class="h-3 w-3 text-[var(--gosslan-on-primary)]" /></div></template>`;
  assert.deepEqual(findPrimaryFillWithoutOnPrimary(childInk), [], "前景写在子元素里也算成对");

  // 进度条/开关底/状态点这类**不承载文字**的裸主色填充是合法用法，不许顺手要求配对。
  assert.deepEqual(
    findPrimaryFillWithoutOnPrimary(`<template><div class="h-1 w-full bg-[var(--gosslan-primary)]"></div></template>`),
    [],
    "非文字填充不该被要求配前景（否则会把 12 处合法用法全判成缺陷）",
  );

  // ⚠️ 注释不许参与判定：这条曾经让护栏"因为注释而通过"。
  const commentOnly =
    `<template><!-- 旧写法 bg-[var(--gosslan-primary-active)] text-white 已废弃 --><span class="text-[var(--gosslan-text)]">ok</span></template>`;
  assert.deepEqual(findPrimaryFillWithoutOnPrimary(commentOnly), [], "模板注释里的示例不算调用点");

  // script 段里解释设计的字符串同样不算（只扫 <template>）。
  const scriptOnly =
    `<script setup>const why = "不要写 bg-[var(--gosslan-primary-active)] text-white";</script>\n<template><p>hi</p></template>`;
  assert.deepEqual(findPrimaryFillWithoutOnPrimary(scriptOnly), [], "script 里的说明文字不算调用点");
});

test("55 :: 真实树全绿，且分母现算（有活调用点才证明这条判据不是空转）", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 50, `只扫到 ${files.length} 份 .vue ⇒ 遍历路径大概错了，这条绿不算数`);

  const bad: string[] = [];
  let fills = 0;
  let pairs = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    for (const issue of findPrimaryFillWithoutOnPrimary(src)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
    // 分母只数**模板里真的写出来的**类名：注释里那句"以前写 …"会把计数抬上去，
    // 抬上去的下限就变成"注释很多"也算绿，量不到调用点还在不在。
    const s = src.indexOf("<template");
    const e = src.lastIndexOf("</template>");
    if (s < 0 || e <= s) continue;
    const tpl = src.slice(s, e).replace(/<!--[\s\S]*?-->/g, (m) => m.replace(/[^\n]/g, " "));
    fills += (tpl.match(/bg-\[var\(--gosslan-primary-(active|hover)\)\]/g) ?? []).length;
    pairs += (tpl.match(/text-\[var\(--gosslan-on-primary\)\]/g) ?? []).length;
  }
  assert.deepEqual(bad, [], `以下位置用了主色实底却没配前景：\n${bad.join("\n")}`);
  // 下限：填充与前景都必须是"真的在用"，否则这条判据退化成对空文件的断言。
  assert.ok(fills >= 20, `模板里实底调用点只有 ${fills} 处 ⇒ 被守的东西消失了`);
  assert.ok(pairs >= 20, `模板里配档前景只有 ${pairs} 处 ⇒ 成对写法没被接上`);
  console.log(`· 55 分母：扫 ${files.length} 份 .vue，模板内实底 ${fills} 处 / 配档前景 ${pairs} 处，缺陷 0 处`);
});

// ---------------- 56：禁用态透明度的"家"有几个 ----------------
//
// §2.2 明写「禁止每个组件各自定义一套」。禁用态这一族今天有 4 个不同 α、三十多处声明，
// 而且**没有 token** —— 它是这条规则现存最大的破口（收口会改到约 30 个控件的观感，属单独决策）。
// 收口之前先把"别再多一家"钉住：档位数量只许降不许升。
// 这属静默漂移（多加一档没人看得出来），所以才配棘轮；观感本身由 tokenContrast 的
// DISABLED_CONTRAST_CONTRACT 逐族量比值。

test("56: 禁用态透明度只许现有 4 档，第 5 档就是又各自定义一套", () => {
  const srcDir = join(import.meta.dirname, "..");
  const vueFiles = collectVueFiles(join(srcDir, "components")).concat(collectVueFiles(join(srcDir, "layouts")));
  const tiers = new Set<number>();
  let sites = 0;
  for (const f of vueFiles) {
    for (const a of disabledOpacityFromClasses(readFileSync(f, "utf8"))) {
      tiers.add(a);
      sites += 1;
    }
  }
  const css = readFileSync(join(srcDir, "style.css"), "utf8");
  // 2026-10-24：CSS 侧那两档收进了 `--gosslan-disabled-alpha*`，所以这里**必须带作用域**去解 var ——
  // 不带就只剩 29 处，分母下限会红（那次红是对"判据没跟着搬"的正确报警，不是提取器坏了）。
  const scopes = parseTokenScopes(css);
  for (const a of disabledOpacityFromRule(css, "disabled", scopes.light)) {
    tiers.add(a);
    sites += 1;
  }
  const sorted = [...tiers].sort((a, b) => a - b);
  console.log(`· 56 禁用态 α：扫 ${vueFiles.length} 份 .vue + style.css，${sites} 处声明，档位 ${sorted.join(" / ")}`);
  // 分母下限：提取器瞎了会把棘轮变成永真的绿（必须能证明它看见了真实写法）。
  // 2026-10-28：动作按钮收口到 Primary/Danger/Secondary 三个组件后，手写副本上的
  // `disabled:opacity-40/90` 被删掉一批（实测 30+ → 27），下限随之下调 —— 它守的是
  // "提取器还看得见真实写法"，不是"副本越多越好"。
  assert.ok(sites >= 24, `只扫到 ${sites} 处禁用态透明度声明 ⇒ 提取器没吃到真实写法，这条不算证据`);
  assert.ok(sorted.length <= 4, `禁用态透明度有 ${sorted.length} 档（${sorted.join(", ")}），超过现有 4 档`);
});

test("56 :: style.css 的禁用规则只许走 token，不许再写字面 opacity", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const bare: string[] = [];
  for (const m of css.matchAll(/([^{}]*)\{([^{}]*)\}/g)) {
    if (!m[1].includes("disabled")) continue;
    for (const o of m[2].matchAll(/opacity:\s*([^;]+);/g)) {
      if (!o[1].trim().startsWith("var(")) bare.push(`${m[1].trim().replace(/\s+/g, " ")} → opacity: ${o[1].trim()}`);
    }
  }
  assert.deepEqual(bare, [], `禁用态又各自写死透明度了：\n${bare.join("\n")}`);

  // 阳性对照：把真树里的一条按回字面值 ⇒ 这条必须咬（不然它只是个恒真断言）。
  const mutated = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8")
    .replace(".gosslan-menu-item:disabled {\n  opacity: var(--gosslan-disabled-alpha-menu);", ".gosslan-menu-item:disabled {\n  opacity: 0.45;");
  assert.notEqual(mutated, css, "变异没落到盘上（锚点漂了）⇒ 这条对照不算证据");
  const hits: string[] = [];
  for (const m of mutated.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]*)\{([^{}]*)\}/g)) {
    if (!m[1].includes("disabled")) continue;
    for (const o of m[2].matchAll(/opacity:\s*([^;]+);/g)) {
      if (!o[1].trim().startsWith("var(")) hits.push(o[1].trim());
    }
  }
  assert.deepEqual(hits, ["0.45"], "按回字面值必须被抓到");
});

// ---------------- ㊽ 两级切段循环只有一个家（DUP-06） ----------------

test("手写的两级切段循环要被抓到，并指准行号", () => {
  const buggy = `<script setup lang="ts">
const segments = computed(() => {
  const out = [];
  for (const s of splitEmoji(props.text)) {
    out.push(...linkify(s.value, names));
  }
  return out;
});
</script>`;
  const issues = findHandRolledSegmentLoops(buggy);
  assert.equal(issues.length, 1);
  assert.equal(issues[0].line, 4, "应精确指到 for 那一行");
  assert.match(issues[0].message, /useMessageSegments/);
});

test("改用 useMessageSegments 之后通过", () => {
  const fixed = `<script setup lang="ts">
const segments = useMessageSegments(
  () => props.text,
  () => props,
);
</script>`;
  assert.deepEqual(findHandRolledSegmentLoops(fixed), []);
});

test("真实仓里切段循环只在家里，且三个渲染件都接上了那个家", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string): void => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.(vue|ts)$/.test(e.name) && !/\.test\.ts$/.test(e.name)) files.push(full);
    }
  };
  walk(srcDir);
  const rel = (f: string): string => f.slice(srcDir.length + 1).replaceAll("\\", "/");
  assert.ok(files.length >= 200, `只扫到 ${files.length} 个源文件 ⇒ 遍历器坏了，下面两条都是空集恒绿`);
  const loopers = files
    .filter((f) => findHandRolledSegmentLoops(readFileSync(f, "utf8")).length > 0)
    .map(rel);
  assert.deepEqual(loopers, ["composables/useMessageSegments.ts"], "切段循环又长出第二份（家被绕过）");
  for (const c of [
    "components/message/MentionText.vue",
    "components/message/MessageTextBubble.vue",
    "components/message/MessageContentModal.vue",
  ]) {
    const src = readFileSync(join(srcDir, c), "utf8");
    assert.ok(src.includes("useMessageSegments("), `${c} 没接上那个家 ⇒ 家有了没人接，判据等于没守`);
    // 直接 import 切分原语 = 又打算自己拼一遍；家接上之后这两个 import 都该消失。
    assert.ok(!/from "@\/utils\/(emoji|linkify)"/.test(src), `${c} 还在自己 import 切分原语`);
  }
});

test("与我相关高亮统一使用 mention-token--self，普通 @不复用高亮", () => {
  const srcDir = join(import.meta.dirname, "..");
  const token = readFileSync(join(srcDir, "components/message/MentionToken.vue"), "utf8");
  assert.match(token, /'mention-token--self': self/, "共享提及件没有按 self 切高亮");
  assert.match(token, /:style="self \? undefined/, "@我高亮不能被气泡 inline 色覆盖");
  for (const rel of [
    "components/message/MentionText.vue",
    "components/message/MessageTextBubble.vue",
    "components/message/MessageContentModal.vue",
  ]) {
    const src = readFileSync(join(srcDir, rel), "utf8");
    assert.match(src, /<MentionToken\b/, `${rel} 没有复用共享提及件`);
    assert.doesNotMatch(src, /class="mention-token"/, `${rel} 又手写了一份提及样式`);
  }
  for (const rel of [
    "components/TodoCardBubble.vue",
    "components/TodoDetailFields.vue",
    "components/GroupTasksBoard.vue",
    "components/MessageItem.vue",
  ]) {
    const src = readFileSync(join(srcDir, rel), "utf8");
    assert.match(src, /mention-token--self/, `${rel} 的与我相关提示没有走高亮`);
  }
});

test("非好友资料：统一 resolver 覆盖 peer/群成员/共同群，路由不再只认好友表", () => {
  const srcDir = join(import.meta.dirname, "..");
  const opener = readFileSync(join(srcDir, "composables/useOpenProfile.ts"), "utf8");
  assert.match(opener, /function resolveProfileTarget/, "缺统一资料对象解析");
  assert.match(opener, /chat\.peers\.find/, "已知 peer 不能打开资料");
  assert.match(opener, /group\.members\.includes\(id\)/, "仅群成员线索不能打开资料");
  assert.match(opener, /commonGroups/, "共同群没有从当前群关系派生");
  assert.doesNotMatch(opener, /if \(!chat\.friends\.some[\s\S]{0,160}?return false;/, "非好友又被好友表一票否决");
  const layout = readFileSync(join(srcDir, "layouts/ResponsiveLayout.vue"), "utf8");
  assert.equal((layout.match(/resolveProfileTarget\(/g) ?? []).length >= 3, true, "两处 watcher 与打开入口没有共用 resolver");
  assert.doesNotMatch(layout, /!chat\.friends\.some\(\(f\) => f\.device_id === id\)/, "深链校验仍只认好友表");
});

// ---------------- @提及淡底配方只有一个家（DUP-07） ----------------
//
// 真实重复（审计 §6 DUP-07）：气泡与全文弹窗各写一遍 `color-mix(in srgb, ${fg} 16%, transparent)`。
// 这两处的**前景色来源必须不同**（气泡按气泡底色算对比度、弹窗按面板底色算），所以不能把整个
// `mentionFg` 合并 —— 能合并、也应该合并的是"已知前景色之后怎么调出底色"这一段。
//
// 判据按**形状 + 数量**：那个配方的字面量在 `src` 里只许出现一次（家在 `utils/chatStyle.ts`）；
// 两处消费点必须真的引用那个家（"家有了没人接"是本仓反复付钱的形状）。
test("@提及淡底配方只有一个家：16% 的 color-mix 只许出现在 chatStyle，两处消费点必须引用它", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else if (/\.(ts|vue)$/.test(e.name) && !/\.test\.ts$/.test(e.name)) files.push(full);
    }
  };
  walk(srcDir);

  // ⚠️ 只认 **16%** 这一个数，不认"任意百分比"：`useMessageDisplay.vue` 里那条 18% 是
  // **卡片描边**（`--card-line`），`style.css` 里那条 12% 是没内联样式时的**静态兜底** ——
  // 两者都是别的事实，按"任意百分比"扫会把它们一起卷进这次收口（审计 §6 记的第二种正是这么来的）。
  const RECIPE = /color-mix\(in srgb, \$\{[^}]+\} 16%, transparent\)/;
  // 家里的百分比是个**具名常量**（`MENTION_BG_PERCENT`）：扫描前把它归一成 16，
  // 否则"只有一个家"这条会被家里自己的写法漏掉（第一次跑就是这样空集的）。
  const normalize = (t: string) => t.replace(/\$\{MENTION_BG_PERCENT\}/g, "16");
  const hits: string[] = [];
  for (const f of files) {
    const text = normalize(
      readFileSync(f, "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/<!--[\s\S]*?-->/g, ""),
    );
    if (RECIPE.test(text)) hits.push(f.slice(srcDir.length + 1).replaceAll("\\", "/"));
  }
  assert.deepEqual(
    hits,
    ["utils/chatStyle.ts"],
    `@提及淡底的 16% 配方只许有一个家（utils/chatStyle.ts），实得：\n${hits.join("\n")}`,
  );

  // 两处消费点必须引用那个家，且不许再自己拼一遍
  for (const rel of ["components/message/MessageTextBubble.vue", "components/message/MessageContentModal.vue"]) {
    const src = readFileSync(join(srcDir, rel), "utf8");
    assert.ok(src.includes("mentionHighlightBg("), `${rel} 没接上那个家 ⇒ 家有了没人接，判据等于没守`);
    assert.ok(!RECIPE.test(src), `${rel} 还在自己拼淡底配方`);
  }

  // 正控：量具本身能认出配方（否则上面那条在空集上恒绿）
  assert.ok(RECIPE.test("`color-mix(in srgb, ${fg} 16%, transparent)`"));
  assert.ok(!RECIPE.test("`color-mix(in srgb, ${ink} 18%, transparent)`"), "18%（卡片描边）不许被算进来");

  // 等价性：家必须产出与旧内联写法**逐字相同**的串（改了它就是改了观感，不该由这次重构顺手改掉）
  assert.equal(mentionHighlightBg("#123456"), "color-mix(in srgb, #123456 16%, transparent)");
  assert.equal(mentionHighlightBg(""), undefined, "没有前景色时必须回 undefined（而不是拼出一个非法色）");
  assert.equal(mentionHighlightBg(undefined), undefined);
});

// ---------------- 跨会话的「按 msg_id 改一条」必须走 utils/messages（TST-02 第一步） ----------------
//
// 背景：store 里这类接线此前**每种都手写一遍**（`for (const [convId, list] of Object.entries(messages.value))`
// + findIndex + 两种不同的赋值写法），而它们是纯逻辑 ⇒ 只能靠"改完手动点一下"验。
// 抽成 `findFirstMessageById` + `replaceMessageAt` 之后，语义（跨会话/第一条/不可变）由
// `utils/messages.test.ts` 驱动；这一条守的是**接线**：那三个 handler 不许再手写跨会话循环。
test("跨会话按 msg_id 改一条不许手写循环：三个 handler 必须走 utils/messages 的家", () => {
  const store = readChatStoreSrc(join(import.meta.dirname, "..", "stores", "useChatStore.ts"));
  const bodyOf = (sig: string) => {
    const at = store.indexOf(sig);
    assert.ok(at >= 0, `store 里找不到 ${sig} ⇒ 锚点写法变了`);
    const open = store.indexOf("{", at);
    let depth = 0;
    for (let i = open; i < store.length; i += 1) {
      if (store[i] === "{") depth += 1;
      else if (store[i] === "}") {
        depth -= 1;
        if (depth === 0) return store.slice(at, i + 1);
      }
    }
    return store.slice(at);
  };
  // 5.15.47：原正则只认 `[convId, list]` 这一种解构 ⇒ `[, msgs]` 的写法整片漏掉
  //（`onFileCancelled` 就是这么逃过去的，review 抓到的）。
  const CROSS_CONV = /for\s*\(\s*const\s*\[[^\]]*\]\s*of\s*Object\.entries\(messages\.value\)/;
  for (const [sig, helper] of [
    ["function onFileFailed(", "transferFailureMsgIds("],
    ["function onMessageRenderChanged(", "findFirstMessageById("],
    ["function onMessageRecalled(", "findFirstMessageById("],
    ["onFileCancelled: (transferId) => {", "markStatusInCache("],
    // 审计第 4 项：带结论的状态变更也走全缓存那个家，不许手写跨会话循环。
    ["onMessageStatusChanged: (msgId, status) => {", "markStatusInCache("],
  ] as const) {
    const body = bodyOf(sig);
    assert.ok(!CROSS_CONV.test(body), `${sig} 又手写跨会话循环了 ⇒ 回到"每处一份、没法单测"的形状`);
    assert.ok(body.includes(helper), `${sig} 没走 ${helper} 那个家`);
  }
  // 正控：把家换成手写循环，尺子必须说"有"（否则这条在空集上恒绿）
  const gutted = store.replace(
    "const hit = findFirstMessageById(messages.value, [msgId]);",
    "for (const [convId, list] of Object.entries(messages.value)) { void convId; void list; }",
  );
  assert.notEqual(gutted, store, "正控没落进去 ⇒ 锚点写法变了");
  assert.ok(CROSS_CONV.test(gutted));
});

// ---------------- 会话内那两处也必须走家（TST-02 第二步） ----------------
//
// 第一步把**跨会话**的三段收进了 `utils/messages`；这一步收的是**会话内**那两处
// （`onMessageAcked` 的送达提升、重发时的原地回退）。它们的边界是"哪个会话由调用方给"，
// 所以用的是 `patchMessageInConv` 而不是 `findFirstMessageById`——判据要把这个区分也钉住。
test("会话内的按 msg_id 改一条也走家：store 里不再有手写的 findIndex(msg_id)", () => {
  const store = readChatStoreSrc(join(import.meta.dirname, "..", "stores", "useChatStore.ts"));
  const HAND = /\.findIndex\(\(m\)\s*=>\s*m\.msg_id/g;
  const hits = [...store.matchAll(HAND)].length;
  assert.equal(hits, 0, `store 里还有 ${hits} 处手写 findIndex(msg_id) ⇒ 回到"每处一份、没法单测"`);
  // 同族但写法不同的第二种（`.find(m => m.msg_id …)`）也一并归零：
  // 5.15.47 之前 `onFileCancelled` 正是用它，而当时只数 findIndex ⇒ 判据量不到。
  const FIND = /\.find\(\s*\(?\s*m\s*\)?\s*=>\s*m\.msg_id/g;
  const findHits = [...store.matchAll(FIND)].length;
  assert.equal(findHits, 0, `store 里还有 ${findHits} 处手写 .find(m => m.msg_id)`);
  const uses = [...store.matchAll(/patchMessageInConv(?:Local)?\(/g)].length;
  assert.ok(uses >= 2, `patchMessageInConv 族只被用了 ${uses} 处（下限 2：送达提升 + 重发回退）`);
  // 正控：把一处换回手写 findIndex，尺子必须说"有"
  const gutted = store.replace(
    'const hit = patchMessageInConvLocal(messages.value, convIdOfMessage(msgId), msgId, (m) => ({',
    'const i = (messages.value[convId] ?? []).findIndex((m) => m.msg_id === msgId); void i;\n        const hit = patchMessageInConvLocal(messages.value, convIdOfMessage(msgId), msgId, (m) => ({',
  );
  assert.notEqual(gutted, store, "正控没落进去 ⇒ 锚点写法变了");
  assert.ok(HAND.test(gutted));
});

// ---------------- 读库结果不许静默折叠成「空」（B1-F7 / B3-F3，2026-10-30） ----------------
//
// 真实缺陷两个：
//  · B1-F7：首屏三处主读 `db::get_messages(...).unwrap_or_default()` —— 读库失败时界面看到的是
//    「这个会话一条记录都没有」，用户会以为聊天记录全没了；
//  · B3-F3：外链/跨子网端点那两族的**读-改-写**里，读失败折叠成空之后紧接着把整份列表写回 ⇒
//    一次读抖动就把用户整份配置覆盖掉。
// 根因还有一层：`db::get_setting` 返回 `Option`（`.ok().flatten()`）⇒ "读失败" 与 "没这条" 不可分。
// 读-改-写路径必须用 `get_setting_checked`（返回 `Result`）。
//
// 判据按形状 + 文件：`commands/` **与** `network/`（含 `network/transport/` 分册）里这些读
// **不许**紧跟着 `unwrap_or_default()`。
// ⚠️ 网络侧是 2026-11-02 才并进面的：原先只扫 `commands/`，所以路由端点与群密钥那三处折叠
// 一直没人看 —— 与"判据存在"不等于"判据覆盖面够"是同一类失误。
test("主读不许把读库失败折叠成空（B1-F7 / B3-F3；网络侧自 5.16.24 并入面）", () => {
  // 形状：`db::<这些读>(…)` 之后（同一表达式里）出现 `.unwrap_or_default()`
  // ⚠️ 间隙里排除 `?`：`get_setting_checked(..)?.unwrap_or_default()` 是**正确**写法
  // （读失败已经在 `?` 处上抛），没有这一条的话它会被当成本条要抓的折叠。
  const FOLD = /db::(get_setting|get_setting_checked|get_messages|get_latest_messages|list_conversations|list_groups)\s*\([^;?]{0,200}?\.unwrap_or_default\(\)/g;
  const probe = (text: string) => [...text.matchAll(FOLD)].map((m) => m[0].slice(0, 60));
  const SRC = join(import.meta.dirname, "..", "..", "src-tauri", "src");
  // 面：命令层 **与** 网络层。原先只扫 `commands/`，于是网络侧三处折叠（路由端点拨号循环那一处 +
  // 群密钥那两处）谁都没看见 —— 2026-11-02 抽闭环矩阵 `F-PRE-019` 那行时才逐处现读出来。
  const ROOTS: { label: string; min: number }[] = [
    { label: "commands", min: 20 },
    { label: "network", min: 6 },
    { label: "network/transport", min: 30 },
  ];
  // 已登记的有意折叠（**带理由，且理由必须在源码里对得上** —— 不是豁免名单，是"读过实现后的判断"）。
  // ⚠️ key 用**相对路径**而不是文件名：`commands/relay.rs` 与 `network/transport/relay.rs` **同名**，
  // 按文件名豁免的话后者会白拿前者的理由（本判据一扩到网络层就正好踩到）。
  const DOCUMENTED: Record<string, string> = {
    "commands/relay.rs": "没有用户界面能承接错误",
    "commands/channel.rs": "同步、非 Result",
  };
  const hits: string[] = [];
  const scanned: string[] = [];
  for (const r of ROOTS) {
    const dir = join(SRC, ...r.label.split("/"));
    const files = readdirSync(dir).filter((f) => f.endsWith(".rs"));
    assert.ok(
      files.length >= r.min,
      `${r.label} 只扫到 ${files.length} 个 .rs（下限 ${r.min}）⇒ 目录形状变了，本判据的面在缩水`,
    );
    for (const f of files) {
      const key = `${r.label}/${f}`;
      scanned.push(key);
      const src = readFileSync(join(dir, f), "utf8");
      const found = probe(src);
      if (found.length && DOCUMENTED[key]) {
        assert.ok(
          src.includes(DOCUMENTED[key]),
          `${key} 登记成了"有意折叠"，但源码里找不到那句理由（「${DOCUMENTED[key]}」）⇒ 要么它不再是刻意的，要么理由被删了`,
        );
        continue;
      }
      for (const h of found) hits.push(`${key}: ${h}`);
    }
  }
  // 面自己也要有凭据：这三格必须真出现在扫到的清单里 ⇒ "扩面"不会退化成"少扫几个照样绿"。
  for (const must of ["commands/relay.rs", "network/transport.rs", "network/transport/pending_keys.rs"]) {
    assert.ok(scanned.includes(must), `没扫到 ${must} ⇒ 面缩水了，而它恰恰是本批要覆盖的那一格`);
  }
  assert.deepEqual(hits, [], `读库结果被折叠成空（读失败会被当成"没有数据"）：\n${hits.join("\n")}`);
  // 正控：合成两段坏码，检测器必须都认（否则这条在空集上恒绿）
  assert.equal(
    probe(`let v = db::get_setting(&dbc, "k").unwrap_or_default();`).length,
    1,
    "检测器认不出 `get_setting(..).unwrap_or_default()`",
  );
  assert.equal(
    probe(`let v = db::get_messages(&dbc, &c, 10, 0).unwrap_or_default();`).length,
    1,
    "检测器认不出 `get_messages(..).unwrap_or_default()`",
  );
  // 反控：`get_setting_checked(..)?.unwrap_or_default()` 是**正确**写法（读失败已上抛），不许误伤
  assert.equal(
    probe(`db::get_setting_checked(&dbc, "k").map_err(|e| format!("{e}"))?.unwrap_or_default()`).length,
    0,
    "正确写法（checked + ?）被误伤了",
  );
});

// ---------------- 读库折叠的**总量棘轮**（不限函数名，只许降，2026-11-02） ----------------
//
// 上面那条判据的名字是**手抄的六个**（`get_setting` / `get_messages` / `list_conversations` /
// `list_groups` …）。2026-11-02 抽闭环矩阵时把尺子换成不限名字，现数是 **19 处命中**，
// 而这六个名字只看得见 **5 处** ⇒ 14 处折叠从来不在任何判据的视野里
// （`list_friends` / `get_group` / `list_transfers` / `list_group_reads` / `get_todo_messages_for_conns`…）。
// 这正是本仓反复点名的形状：**判据里手抄的名字清单会漂，分母得从真源现算**。
//
// A/C 还在等拍板，所以现在**不能**直接把不限名字的尺子变成"必须为 0"。这条棘轮做的是把洞**封住不让它长**：
//   · 只许降 —— 每落地一批，就把上限改小；调大上限必须说明为什么；
//   · 新增一处折叠 ⇒ 当场红，而不是等下一次抽矩阵才发现。
//
// 间隙里排除 `=>` 是必要的（第一版没排，实测数到 12、其中 3 条是假阳性）：
// 修好之后的形状是 `match db::get_..(..) { Ok(v) => v.unwrap_or_default(), Err(..) => ... }` ——
// 键不存在时折成空**是对的**，读失败已经在 `Err` 那一臂分开处理了。
// 不排 `=>` 就会把这种正确写法数进来，逼着后来人把上限当噪音调大。
//
// 现算 composition 写在下面 CEILING 那几行；这里只说**为什么允许有非零的上限**：
// 剩下的每一处都是**已裁决的豁免**（在 `docs/protocol-invariants.md` 的例外登记里有理由、
// 代码侧有 `INV-EXCEPTION: INV-P36` 标记，两侧由 `check-invariant-exceptions.mjs` 双向对账）。
// ⚠️ 这段说明刻意**不写 file:line** —— 上一版写了五处行号，本仓自己就把它漂掉过两次（改一次漂一次，
// 而且没有任何判据看得见）。要读落点去读例外登记那张表，它至少有双向对账。
test("读库折叠总量是棘轮：不限名字的尺子只许降", () => {
  const SRC = join(import.meta.dirname, "..", "..", "src-tauri", "src");
  // ⚠️ 2026-11-02 深夜扩面：这把尺子原先锚在**名字前缀 `db::`** 上，而它头顶写的注释是"不限名字"——
  // 那是半句话：`crate::content::store::*` 同样吃 `&dbc`、同样返回 `Result`，当时一处都数不到。
  // 现算把它逼出来的过程本身就是记录：把锚换成「第一个实参是连接句柄」之后，同一棵树从 9 变 13，
  // 多出的 4 处全在内容补拉这一族（`store::list` 折成"没有传输"、`store::get` 折成"从头取"、
  // `list_resumable_for_peer` 折成"这台对端没有要补的"）⇒ 四处当场补 `match` + 具名码，上限不动。
  const ANY =
    /(?:[a-z_][a-z_0-9]*::)+([a-z_][a-z_0-9]*)\s*\(\s*&?(?:mut )?(?:dbc|conn|tx|db|c)\b(?:(?!=>)[^;?]){0,200}?\.unwrap_or_default\(\)/g;
  const WHITE = /db::(get_setting|get_setting_checked|get_messages|get_latest_messages|list_conversations|list_groups)\s*\((?:(?!=>)[^;?]){0,200}?\.unwrap_or_default\(\)/g;
  // 只许往下改：19（B 档 5 处）→ 17（get_group 分档）→ 12（A 档补留痕）→ 9（尺子收紧，见上）
  // → 13（锚从 `db::` 前缀换成"吃连接句柄"，多看见 4 处内容补拉的折叠）→ **9**（那 4 处同批修掉）
  // → **5**（C 档那 4 处群读按负责人 2026-11-02 的拍板改为「保持折叠 + 具名码留痕」）。
  // 现在这 5 处**全部**是例外登记里有理由的那几处（`logs.rs` 装饰性群名、`relay.rs` server+token、
  // `group_announcements.rs` 下游 CASE WHEN 挡住、`mobile_picker.rs` 多留不误删）⇒ 这一族除了已裁决的
  // 豁免一条不剩。⚠️ 但别把"两处数字相等"当对账：登记册里还有 `channel.rs` 那类**不被这把尺子数到**的
  // 形状（它折的是同步诊断计数），真正的双向对账是 `check-invariant-exceptions.mjs` 那一条。
  const CEILING = 5;

  const files: string[] = [];
  const stack = [SRC];
  while (stack.length) {
    const d = stack.pop() as string;
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory()) stack.push(p);
      else if (e.name.endsWith(".rs")) files.push(p);
    }
  }
  assert.ok(files.length >= 150, `只扫到 ${files.length} 个 .rs ⇒ 目录形状变了，这把尺子的面在缩水`);

  // 数据库调用的普通 Option 实参也可能取默认值。仅屏蔽完整的局部变量实参，
  // 保留调用本身及所有嵌套 DB 表达式，避免内层实参抢走外层真正的折叠。
  const dbReadSurface = (src: string) => src.replace(
    /(,\s*[a-z_][a-z_0-9]*(?:\.as_deref\(\))?)\.unwrap_or_default\(\)(?=\s*[,)])/g,
    "$1",
  );
  const countReads = (src: string) => [...dbReadSurface(src).matchAll(ANY)].length;
  const withDefaultArg = "db::check(&dbc, id, peer_key.as_deref().unwrap_or_default(), me)";
  assert.equal(countReads(withDefaultArg), 0);
  assert.equal(countReads(withDefaultArg + ".unwrap_or_default()"), 1);
  assert.equal(countReads("db::check(&dbc, db::read(&dbc, id).unwrap_or_default())"), 1);
  assert.equal(countReads("store::read(&conn, id).unwrap_or_default()"), 1);
  let any = 0;
  let white = 0;
  for (const f of files) {
    const src = dbReadSurface(readFileSync(f, "utf8"));
    any += [...src.matchAll(ANY)].length;
    white += [...src.matchAll(WHITE)].length;
  }

  assert.ok(
    any <= CEILING,
    `读库折叠命中 ${any} 处，超过棘轮上限 ${CEILING} ⇒ 新增长了一处"读失败当没有数据"。` +
      `要落地就往下改上限，不许往上调（调大等于把洞重新变成沉默的）。`,
  );
  // 这条棘轮存在的理由就是"白名单看不见" —— 如果哪天两者相等，说明白名单已经扩到全量，
  // 那时该做的是把上面那条判据改成不限名字，并删掉这条棘轮的豁免说明。
  assert.ok(
    white < any,
    `白名单已经能数到 ${white}/${any} ⇒ 名字清单不再瞎了，本条棘轮与上面那条判据该合成一条`,
  );
  // 正控①：合成一处不在白名单里的 `db::` 折叠必须被抓到
  assert.equal(
    [..."let x = db::list_something_new(&dbc).unwrap_or_default();".matchAll(ANY)].length,
    1,
    "不限名字的尺子自己失效了 ⇒ 上面那两个数是假的",
  );
  // 正控②（2026-11-02 扩面的那条腿）：**不带 `db::` 前缀、但吃同一个连接句柄**的读同样得数到 ——
  // 少了这一条，"锚换成连接句柄"这件事本身没有凭据，下一次换家族（`content::store::` 之外还有）
  // 又会退化成看不见的洞。
  assert.equal(
    [
      ..."let rows = crate::content::store::list_something_new(&dbc, 200).unwrap_or_default();".matchAll(ANY),
    ].length,
    1,
    "锚点没落在连接句柄上 ⇒ 换家族就读不见（`store::` 那四处当初就是这么漏的）",
  );
  // 反控：不吃连接的折叠不属于"读库"这一族，不许被算进来（否则上限会被别的家族顶高，
  // 而真正该降的那个数字反而看不见）。
  assert.equal(
    [..."let s = serde_json::to_string(&v).unwrap_or_default();".matchAll(ANY)].length,
    0,
    "不吃连接句柄的调用被数进来了 ⇒ 这把尺子量的是别的家族，不是读库折叠",
  );
  // 反控：`match` 里"键不存在才折成空"是**正确形状**，不许被数成折叠
  // （少了这条，收紧规则会被悄悄改回宽松 —— 上限就得跟着涨，洞重新变成沉默的）
  assert.equal(
    [
      ..."match db::get_setting_checked(&c, K) { Ok(v) => v.unwrap_or_default(), Err(_) => { note(); } }".matchAll(
        ANY,
      ),
    ].length,
    0,
    "正确形状（Err 已单独处理）被数进来了 ⇒ 棘轮会把修好的代码也当债",
  );
});

/**
 * A 档六格的「读失败 ⇒ 界面错误档」必须**接上**（2026-11-02 拍板执行，INV-P36 的界面半边）。
 *
 * 钉两件事，缺一格都会退化成"代码里有过这件事但没人保证它还在"：
 * ① 后端五个命令体不许把读失败折回空值（`按空显示` 那一族文案就是折叠的现场证据）；
 * ② 前端每一格都得有"错误档 + 重试"的接线（store 导出错误键 + 消费组件带 role="alert"）。
 * 用**文案锚**而不是行号：行号没有机器凭据、改一次漂一次（本仓点过名的老坑）。
 */
const A_TIER_SITES: Array<{ file: string; fn: string; code: string }> = [
  { file: "commands/friends.rs", fn: "pub async fn get_friends(", code: "FRIENDS_LIST_READ_FAILED" },
  { file: "commands/chat.rs", fn: "pub async fn get_group_todo_messages(", code: "TODO_BADGE_READ_FAILED" },
  { file: "commands/files.rs", fn: "pub async fn get_transfers(", code: "TRANSFER_LEDGER_READ_FAILED" },
  { file: "commands/groups.rs", fn: "pub async fn get_group_reads_batch(", code: "GROUP_READS_LIST_READ_FAILED" },
  { file: "commands/relay.rs", fn: "pub async fn get_relay_config(", code: "RELAY_CONFIG_READ_FAILED" },
];
/** 取 `pub async fn NAME(` 到下一个顶层 `pub ` 之间的正文（粗糙但够钉这一对文案锚）。 */
function rustFnBody(src: string, sig: string): string {
  const i = src.indexOf(sig);
  assert.ok(i >= 0, `找不到 ${sig} ⇒ 锚点失效（函数改名/搬家必须同步这条判据）`);
  const rest = src.slice(i + sig.length);
  const j = rest.search(/\npub (async )?fn |\n#\[tauri::command/);
  return j < 0 ? rest : rest.slice(0, j);
}
test("A 档读失败的界面错误档必须接上（后端不许折回空 + 前端要有错误档与重试）", () => {
  const CMD = join(import.meta.dirname, "..", "..", "src-tauri", "src");
  for (const site of A_TIER_SITES) {
    const source = readFileSync(join(CMD, site.file), "utf8");
    const body = rustFnBody(source, site.fn);
    assert.ok(
      (site.file === "commands/groups.rs" ? source : body).includes(site.code),
      `${site.file} 的 ${site.code} 留痕不见了`,
    );
    assert.ok(
      body.includes("上抛给界面") || body.includes("group_reads_batch_blocking(s, group_ids)"),
      `${site.file}：读失败必须上抛给界面，不许再折成空值（界面会把它画成"没有数据"）`,
    );
    assert.ok(
      !body.includes("按空显示"),
      `${site.file}：仍写着"按空显示"⇒ 这一格被改回折叠了（INV-P36 的界面半边回归）`,
    );
  }
  const store = readChatStoreSrc(join(import.meta.dirname, "..", "stores", "useChatStore.ts"));
  const list = readFileSync(join(import.meta.dirname, "..", "components", "ConversationList.vue"), "utf8");
  const task = readFileSync(join(import.meta.dirname, "..", "components", "TaskCenter.vue"), "utf8");
  const relay = readFileSync(
    join(import.meta.dirname, "..", "components", "settings", "NetworkSection.vue"),
    "utf8",
  );
  const chatWin = readFileSync(join(import.meta.dirname, "..", "components", "ChatWindow.vue"), "utf8");
  const layout = readFileSync(join(import.meta.dirname, "..", "layouts", "ResponsiveLayout.vue"), "utf8");
  // ⚠️ 「导出了」只是半个守卫：2026-11-02 本判据第一版就漏了两个**只写不读**的 ref
  // （`openTodosError` / `groupReadsErrors`）—— 它们编译过、导出过、门禁全绿，而界面一处都没读，
  // 于是「读失败不画成空态」这句话对它们根本没兑现。现在两头都要：store 导出 + 某个组件真的读它。
  const uiFiles = [list, task, relay, chatWin, layout];
  for (const k of [
    "friendsError",
    "transfersError",
    "contentTransfersError",
    "messageOpsError",
    "groupReadsErrors",
    "groupDeliveryErrors",
  ]) {
    assert.ok(store.includes(`    ${k},`), `store 没导出 ${k} ⇒ 组件读不到失败原因，只能画空态`);
    assert.ok(
      uiFiles.some((src) => src.includes(`chat.${k}`)),
      `${k} 只写不读：没有任何组件读它 ⇒ 这一格的「读失败」对用户仍然不可见（假字段）`,
    );
  }
  // 群任务徽标不做常驻错误块（它是个数字、不是列表），但**一次失败的提示不能没有**：
  // 清成 0 等于断言「任务都完成了」，所以保留上一份数字 + toast 一次，这条把 toast 钉住。
  assert.ok(
    /catch \(e\)[\s\S]{0,400}toastError\(e, t\("task\.badgeLoadFailed"\)\)/.test(store),
    "徽标读失败既不更新界面也不提示 ⇒ 用户看到的是「任务都完成了」这种假事实",
  );
  assert.ok(
    /groupReadsLoadFailed[\s\S]{0,600}role="alert"/.test(chatWin),
    "群已读名单读失败没有界面出口（气泡上的绿勾会静默消失 ⇒ 画成「没人读过」）",
  );
  assert.ok(
    /groupReadsLoadFailed[\s\S]{0,1200}common\.retry/.test(chatWin),
    "群已读名单的错误提示没有重试入口",
  );
  // 投递台账摘要同一范式（审计 2026-11-13 P2 #33）：失败保留旧角标，但错误档 + 重试必须在。
  assert.ok(
    /groupDeliveryLoadFailed[\s\S]{0,600}role="alert"/.test(chatWin),
    "群投递台账读失败没有界面出口（角标静默保留旧计数 ⇒ 把过期台账当成最新事实）",
  );
  assert.ok(
    /groupDeliveryLoadFailed[\s\S]{0,1200}common\.retry/.test(chatWin),
    "群投递台账的错误提示没有重试入口",
  );
  // 2026-11-06 第 6 段：错误档从"各写一段 role=alert 的 div"收敛到 `StateBlock`。
  // 判据跟着搬家：不再盯组件里的 role 字面量，而是盯"这个面板确实挂了错误档 StateBlock"；
  // role=alert 由 StateBlock 自己保证（下面那条钉住它，避免搬家后没人管可访问语义）。
  assert.ok(/<StateBlock[\s\S]{0,80}v-if="friendsLoadFailed"/.test(list), "好友列表没有错误档（空态会说谎）");
  assert.ok(/<StateBlock[\s\S]{0,200}:title="ledgerError"/.test(task), "任务中心没有错误档");
  const stateBlockSrc = readFileSync(join(import.meta.dirname, "..", "components", "ui", "StateBlock.vue"), "utf8");
  assert.match(stateBlockSrc, /:role="kind === 'error' \? 'alert'/, "StateBlock 自己丢了 role=alert ⇒ 全站错误档的读屏语义一起消失");
  // 反例自证：手写块不再是合法形状（否则上面的正控可以靠"随便找个 div"通过）。
  assert.ok(
    !/<StateBlock[\s\S]{0,80}v-if="friendsLoadFailed"/.test('<div v-if="friendsLoadFailed" role="alert">x</div>'),
    "判据认不出手写错误块 ⇒ 这条在空转",
  );
  assert.ok(/relayLoadError[\s\S]{0,200}role="alert"/.test(relay), "中继配置没有内联错误档");
  for (const [name, src] of [["好友列表", list], ["任务中心", task], ["中继配置", relay]] as const) {
    assert.ok(src.includes('t("common.retry")') || src.includes("t('common.retry')"), `${name} 的错误档没有重试入口`);
  }
  // 「空态与错误态都要在」不是同一句话：两个档必须**互斥可达**（v-if / v-else-if）。
  // 只断言"错误块存在"时，把 v-if 写反（或删掉空态那条）会同时出现「读不出来」与「还没有好友」，
  // 或把真·空态整个吞掉 —— 两种都不报。
  assert.ok(
    /friendsLoadFailed = computed\(\s*\(\) =>[\s\S]{0,160}friends\.length === 0[\s\S]{0,80}!chat\.friendsLoaded[\s\S]{0,80}Boolean\(chat\.friendsError\)/.test(
      list,
    ),
    "friendsLoadFailed 的三态口径被改了（成功过就不该是错误档；`todoRowsLoadState` 同一条口径）",
  );
  // 2026-11-20：通讯录搜索改成**下拉**（结果在浮层里，列表本体不再被搜索替换）⇒
  // 「没有好友」这个空态的判据从"过滤后为空"变成"**通讯录本身**为空"（allFriends）。
  // 判据的**意图**（错误档与空态互斥可达）不变，只搬表达式锚点。
  assert.ok(
    /v-if="friendsLoadFailed"[\s\S]{0,700}v-else-if="allFriends\.length === 0"/.test(list),
    "好友栏的错误档与空态不互斥：要么空态被吞掉，要么两条一起画",
  );
  assert.ok(
    /rows\.length === 0 && ledgerError"[\s\S]{0,600}v-else-if="rows\.length === 0"[\s\S]{0,160}t\(["']task\.empty["']\)/.test(
      task,
    ),
    "任务中心的错误档与空态不互斥（或「没有进行中的任务」被删）",
  );
  assert.ok(
    /relayLoadError\.value = null/.test(relay),
    "中继配置：读成功也没有清错误 ⇒ 一次失败之后错误块永远挂着",
  );
  // 正控：把折叠文案装回去，同一把尺子必须说"违规"（否则上面的 !includes 是空判）。
  const smuggled = rustFnBody(
    'pub async fn get_friends(x: u8) -> Vec<u8> {\n  let _ = "FRIENDS_LIST_READ_FAILED 好友列表按空显示";\n  Vec::new()\n}\npub async fn other() {}',
    "pub async fn get_friends(",
  );
  assert.ok(smuggled.includes("按空显示"), "正控失效：合成串没被取进函数体");
  assert.ok(!smuggled.includes("上抛给界面"), "正控失效：合成串不该带上抛文案");
});

// ---------------- 群任务建卡的通知闸门必须**接在** maybeNotify 上（2026-11-02） ----------------
//
// `todoCardConcernsMe` 那条纯函数判据只证明"算得对"，不证明"长在通知这条路上"。
// 真实风险是判据写完、调用点漏接或被挪到别的分支 ⇒ 全群打扰照旧，而测试全绿
// （本仓治过的那类：`flush_pending_files` 的在途闸门、`restore_pending_requests` 的启动接线）。
test("群任务建卡通知闸门必须接在 maybeNotify 上（B：接线判据）", () => {
  const src = readChatStoreSrc(join(import.meta.dirname, "..", "stores", "useChatStore.ts"));
  const body = tsFnBody(src, "function maybeNotify(");
  assert.ok(body.length > 200, `只截到 ${body.length} 字符的函数体 ⇒ 截取锚点变了，本判据要跟着改名`);
  const calls = body.split("todoCardConcernsMe(").length - 1;
  assert.equal(calls, 1, `maybeNotify 里对 todoCardConcernsMe 的调用是 ${calls} 次（必须恰好 1 次：0＝没接上，2＝同一件事两个计算点）`);
  // 位置也要对：闸门必须在"我自己发的不通知"那一条之后（否则 sender 过滤被绕过，自己建卡也会弹）
  const self = body.indexOf('rec.sender_id === myId');
  assert.ok(self >= 0, "「自己发的不通知」那条不在了 ⇒ 本判据的位置断言要跟着改");
  assert.ok(
    body.indexOf("todoCardConcernsMe(") > self,
    "建卡闸门必须排在 sender 过滤「之后」（它只负责少打扰别人，不该影响自己发的那一条）",
  );
  // 反控：这一格只拦通知，不许顺手改未读口径
  assert.ok(
    body.includes("if (!countsTowardUnread(rec.kind)) return;"),
    "未读口径那条不在了 ⇒ 卡片可能连未读都不计了（那不在本次拍板范围内）",
  );
});

// ---------------- 设置落库失败不许静默（B1-F4，2026-10-30） ----------------
//
// `persistSettings` 的 catch 原先只有一句 `/* 忽略：离线或后端暂不可用时不影响本地使用 */`。
// 「界面已按用户意图生效」这一点没错，但**库里没写**：重启后变回旧值，而用户此前拿不到任何线索
// （审计 B1-F4）。判据是形状 + 词典两向：
//  ① 那个 catch 里必须有一次带词典 key 的 toast 与一条 console 线索；
//  ② 不许退化回空 catch（否则"静默"会以任何理由回来）；
//  ③ 那个 key 必须两册词典都有（只加中文 ⇒ 英文界面看到的是 key 原样）。
test("设置落库失败必须上屏（B1-F4）", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "stores", "useAppStore.ts"), "utf8");
  const start = src.indexOf("async function persistSettings()");
  assert.ok(start >= 0, "persistSettings 不见了 ⇒ 本判据要跟着改名");
  const body = src.slice(start, src.indexOf("\n  }\n", start));
  assert.ok(body.length > 400, `只截到 ${body.length} 字符的函数体 ⇒ 截取锚点变了`);

  assert.ok(
    body.includes('toast(t("settings.toast.saveFailed"), "error")'),
    "设置落库失败没有上屏 ⇒ 用户改完设置、重启后变回旧值，却没有任何提示",
  );
  assert.ok(
    /console\.warn\(\s*"\[settings\]/.test(body),
    "设置落库失败没有留 console 线索 ⇒ 排障时连「有没有尝试写」都看不到",
  );
  // ★ 2026-11-02 补上原本缺的那一半。上面两条只解决「用户当场看见」；这条链在 10-26 审计里的 FAIL 项
  // 是**可诊断可追溯**，而 `console.warn` 到不了日志文件 —— 本仓没有任何把前端 console 转进后端日志的钩子
  // （现读：`src-tauri/` 里的 `console` 只剩 `main.rs` 那句「别开 Windows 控制台窗口」的注释，
  // 且 `src/` 里没有任何 `console.warn =` 之类的改写）。打包后用户报「重启设置变回去了」，
  // 诊断包里这一笔仍然是空的 ⇒ 留痕走已有的 `logFrontendError` 通道（同文件蓝牙那格就是这个形状）。
  assert.ok(
    body.includes('api.logFrontendError("settings-save-failed"'),
    "设置落库失败没进运行日志 ⇒ 只有 toast，事后无从查起（用户没截图就永远对不上）",
  );
  // 反控：空 catch（带不带注释都算）不许回来。
  assert.equal(
    /catch\s*(\(\s*\w*\s*\))?\s*\{\s*(\/\*[^*]*\*\/)?\s*\}/.test(body),
    false,
    "catch 又变回空的了 ⇒ 失败会被彻底吞掉",
  );

  for (const f of ["zh-cn.ts", "en-us.ts"]) {
    const dict = readFileSync(join(import.meta.dirname, "..", "i18n", "locales", f), "utf8");
    assert.ok(
      dict.includes('"settings.toast.saveFailed"'),
      `${f} 缺 settings.toast.saveFailed ⇒ 该语言的用户会看到 key 原样`,
    );
  }
});

/**
 * 「成功无感」：转发成功的反馈来自消息本身（乐观投影已经出现在目标会话底部），
 * 不再额外弹一条 toast。5.16.91 删掉了三处 `chat.toast.forwarded`。
 *
 * 为什么值得钉：这类"成功提示"删掉之后没人会再想起来加回去 —— 但加回去就是
 * 每次转发都打断用户一次。失败提示**必须留着**（删的只是成功那条），
 * 所以这条同时有正控（两个文件仍报失败）。
 */
test("转发成功不再弹 toast（成功无感；失败提示必须保留）", () => {
  const read = (p: string) => readFileSync(join(import.meta.dirname, "..", "components", p), "utf8");
  for (const f of ["ChatWindow.vue", "FavoritePanel.vue"]) {
    const src = read(f);
    assert.equal(
      src.includes('t("chat.toast.forwarded")'),
      false,
      `${f} 又在转发成功时弹 toast 了 ⇒ 成功无感被回退`,
    );
    assert.ok(
      src.includes('toastError(e, t("chat.toast.forwardFail"))'),
      `${f} 连失败提示都没了 ⇒ 转发失败会静默`,
    );
  }
  // 死键不留：两册词典里也不许再有这条（否则 i18n 死键守卫会红，这里给更直白的定位）。
  for (const f of ["zh-cn.ts", "en-us.ts"]) {
    const dict = readFileSync(join(import.meta.dirname, "..", "i18n", "locales", f), "utf8");
    assert.equal(dict.includes('"chat.toast.forwarded"'), false, `${f} 还留着已无引用的 chat.toast.forwarded`);
  }
});

/**
 * 添加好友页的三条跨网段 UX 判据（2026-11-04）：
 * 1. 复制邀请按钮**常驻**：必须落在 `if/else` 分支之后、`</BaseModal>` 之前；
 * 2. 离线灰显作用于**整行**，昵称行不再单独挂 opacity（否则按钮与地址还是亮色）；
 * 3. 邀请文案不再承诺"搜索 ID 就能加我"（搜索只过滤已发现节点，做不到）。
 */
test("添加好友页：复制邀请常驻 + 整行灰显 + 邀请文案不承诺搜 ID", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "AddFriendModal.vue"),
    "utf8",
  );

  // 1) 常驻：最后的 `</template>`（v-else 分支结束）到 `</BaseModal>` 之间必须还有复制按钮
  const baseModalEnd = src.indexOf("</BaseModal>");
  const afterBranch = src.slice(src.lastIndexOf("</template>", baseModalEnd), baseModalEnd);
  assert.ok(
    afterBranch.includes('@click="copyInvite"'),
    "复制邀请按钮又只剩空态分支了 ⇒ 有节点时用户拿不到邀请文案",
  );

  // 2) 整行灰显：v-for 那一层的 div 必须挂 `opacity-60`；昵称行里不许再单独挂
  const rowAt = src.indexOf("v-for=\"p in filteredPeers.list\"");
  const rowOpen = src.indexOf(">", rowAt);
  const rowTag = src.slice(rowAt, rowOpen + 1);
  assert.ok(
    rowTag.includes("'opacity-60': isMaybeOffline(p)"),
    "opacity 没挂在整行（昵称+地址+按钮一起降透明度）上",
  );
  const nickAt = src.indexOf(":title=\"p.nickname\"");
  const nickTag = src.slice(src.lastIndexOf("<div", nickAt), nickAt);
  assert.equal(
    nickTag.includes("opacity-60"),
    false,
    "昵称行又单独挂了 opacity ⇒ 整行灰显会变成两层叠加",
  );

  // 3) 文案：两册词典都不许再出现"搜索…就能加我"这类承诺，且必须保留能力说明
  const dict = (f: string) =>
    readFileSync(join(import.meta.dirname, "..", "i18n", "locales", f), "utf8");
  for (const f of ["zh-cn.ts", "en-us.ts"]) {
    assert.equal(
      /搜索这个设备 ID|search this device ID/i.test(dict(f)),
      false,
      `${f} 仍承诺凭设备 ID 搜索即可加好友`,
    );
  }
  assert.ok(dict("zh-cn.ts").includes("对方添加后即可跨网段互见"), "中文邀请文案缺少能力说明");
  assert.ok(dict("en-us.ts").includes("once they add you"), "英文邀请文案缺少能力说明");
});


// ---------------- 非 ambient 动效：涟漪契约继续保留 ----------------

test("涟漪仍使用 560ms 令牌与显式指令，reduce 下关闭", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8");
  const ripple = readFileSync(join(import.meta.dirname, "..", "directives", "pressRipple.ts"), "utf8");
  assert.match(css, /\.press-ripple[\s\S]*animation:\s*press-ripple-in\s+var\(--gosslan-duration-ripple\)/);
  assert.match(css, /--gosslan-duration-ripple:\s*560ms/);
  assert.match(css, /@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{\s*\.press-ripple\s*\{\s*display:\s*none\s*!important;\s*\}\s*\}/);
  assert.doesNotMatch(ripple, /dataset\.ambient|installAmbient/);
  assert.match(ripple, /active\.length\s*>=\s*2/);
});

test("涟漪反例：删掉 reduce 关闭或同屏上限必须红", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "style.css"), "utf8");
  const ripple = readFileSync(join(import.meta.dirname, "..", "directives", "pressRipple.ts"), "utf8");
  const noReduce = css.replace(/(@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{\s*)\.press-ripple\s*\{\s*display:\s*none\s*!important;\s*\}/, "$1");
  assert.notEqual(noReduce, css, "reduce 涟漪锚点没命中");
  assert.doesNotMatch(noReduce, /@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{\s*\.press-ripple\s*\{\s*display:\s*none\s*!important;\s*\}\s*\}/);
  assert.doesNotMatch(ripple.replace("active.length >= 2", "active.length >= 99"), /active\.length\s*>=\s*2/);
});

// ---------------- SK：消息骨架静态化（2026-11-06 阶段 5 裁决） ----------------

function skeletonSources() {
  const srcDir = join(import.meta.dirname, "..");
  return {
    chatWindow: readFileSync(join(srcDir, "components", "ChatWindow.vue"), "utf8"),
    imageBubble: readFileSync(join(srcDir, "components", "message", "MessageImageBubble.vue"), "utf8"),
  };
}

test("SK-01：现树骨架是静态灰块 + 一次淡入，两个锚点都在（分母现算）", () => {
  const src = skeletonSources();
  assert.deepEqual(checkSkeletonStatic(src), []);
  // 反例自证的前提：锚点真的存在，否则这条判据只是在扫空气。
  assert.match(src.chatWindow, /data-msg-skeleton/);
  assert.match(src.imageBubble, /data-img-skeleton/);
});

test("SK-01 反例自证：给 ChatWindow 骨架塞回循环脉冲必须红", () => {
  const src = skeletonSources();
  // 只认模板里的锚点（注释里也提到了这个属性名，判据会先剥注释再数）。
  const chatWindow = src.chatWindow.replace(
    /\n        data-msg-skeleton\n/,
    '\n        data-msg-skeleton class="animate-pulse"\n',
  );
  const issues = checkSkeletonStatic({ ...src, chatWindow });
  assert.ok(
    issues.some((i) => i.message.includes("SK-01") && i.message.includes("animate-pulse")),
    `期望 SK-01 报红，实际：${JSON.stringify(issues)}`,
  );
});

test("SK-01 反例自证：锚点被改名必须红（否则探针与判据同时扫空）", () => {
  const src = skeletonSources();
  const imageBubble = src.imageBubble.replace(/\n      data-img-skeleton\n/, "\n      data-img-skeleton-old\n");
  const issues = checkSkeletonStatic({ ...src, imageBubble });
  assert.ok(
    issues.some((i) => i.message.includes("SK-01") && i.message.includes("data-img-skeleton")),
    `期望 SK-01 报红，实际：${JSON.stringify(issues)}`,
  );
});

// ---------------- SK-02：首帧骨架 vs 真实布局 ----------------

function bootSkeletonSources() {
  const srcDir = join(import.meta.dirname, "..");
  return {
    skeletonCss: readFileSync(join(srcDir, "boot", "skeleton.css"), "utf8"),
    styleCss: readFileSync(join(srcDir, "style.css"), "utf8"),
    indexHtml: readFileSync(join(srcDir, "..", "index.html"), "utf8"),
    conversationList: readFileSync(join(srcDir, "components", "ConversationList.vue"), "utf8"),
  };
}

test("SK-02：首帧骨架几何与真实布局逐项对账（标题栏 / 标题行 / 对话头 / 输入卡圆角）", () => {
  const src = bootSkeletonSources();
  const issues = checkBootSkeletonGeometry(src);
  assert.deepEqual(issues, [], issues.map((i) => i.message).join("\n"));
  // 分母自证：两边被比的锚点都真的在，判据不是在扫空气。
  assert.match(src.styleCss, /--gosslan-title-h:\s*40px/);
  assert.match(src.skeletonCss, /\.boot-title-row/);
  assert.match(src.indexHtml, /boot-title-row/);
});

test("SK-02 反例自证：cap 写回字面 41 / 删标题行 / 恢复 28px macOS 覆盖必须红", () => {
  const src = bootSkeletonSources();

  const capDrift = src.skeletonCss.replace(
    "height: var(--boot-title-h);",
    "height: 41px;",
  );
  assert.notEqual(capDrift, src.skeletonCss, "锚点没命中：.boot-cap 的 height 变了形状");
  assert.ok(
    checkBootSkeletonGeometry({ ...src, skeletonCss: capDrift }).some((i) => i.message.includes("SK-02") && i.message.includes("标题栏")),
    "cap 40→41 必须红",
  );

  const noTitleRow = src.indexHtml.replace('<div class="boot-title-row">', '<div class="boot-title-row-x">');
  assert.notEqual(noTitleRow, src.indexHtml, "锚点没命中：index.html 的标题行占位变了形状");
  assert.ok(
    checkBootSkeletonGeometry({ ...src, indexHtml: noTitleRow }).some((i) => i.message.includes("SK-02") && i.message.includes("boot-title-row")),
    "删掉标题行占位必须红",
  );

  const macOverride = `${src.skeletonCss}\nhtml.is-mac .boot-cap { height: 28px; }\n`;
  assert.ok(
    checkBootSkeletonGeometry({ ...src, skeletonCss: macOverride }).some((i) => i.message.includes("SK-02") && i.message.includes("is-mac")),
    "恢复 28px macOS 覆盖必须红",
  );
});

// ---------------- SK-03：启动文案不许压在系统按钮下面 ----------------

test("SK-03：骨架启动文案居中，macOS 红绿灯 / Windows 三键两侧都不相交", () => {
  const src = bootSkeletonSources();
  const issues = checkBootCapBrandSafe(src);
  assert.deepEqual(issues, [], issues.map((i) => i.message).join("\n"));
  // 分母自证：被判据依赖的两个锚点都真的在。
  assert.match(src.skeletonCss, /\.boot-cap\s*\{[^}]*justify-content:\s*center/);
  assert.match(src.indexHtml, /class="boot-brand"/);
});

test("SK-03 反例自证：去掉居中后文案回到 14px，必须与红绿灯区相交而报红", () => {
  const src = bootSkeletonSources();
  const leftAligned = src.skeletonCss.replace(
    /(\.boot-cap\s*\{[^}]*?)\n\s*justify-content:\s*center;/,
    "$1",
  );
  assert.notEqual(leftAligned, src.skeletonCss, "锚点没命中：`.boot-cap` 的 justify-content 变了形状");
  const issues = checkBootCapBrandSafe({ ...src, skeletonCss: leftAligned });
  assert.ok(
    issues.some((i) => i.message.includes("SK-03") && i.message.includes("红绿灯")),
    `去掉居中必须红（左对齐 14px 会压在 0–78px 的红绿灯区里），实际：${JSON.stringify(issues)}`,
  );
});

// ---------------- SK-04：骨架几何与真实布局同一个来源 ----------------

/**
 * 真实布局里「必须引用同一个 token」的组件。
 * 每加一条规则就要在这里加一份源码 —— 这是判据不空转的分母。
 */
function bootTokenSources() {
  const srcDir = join(import.meta.dirname, "..");
  const read = (p: string) => readFileSync(join(srcDir, p), "utf8");
  return {
    skeletonCss: read("boot/skeleton.css"),
    styleCss: read("style.css"),
    sources: {
      "style.css": read("style.css"),
      "components/TitleBar.vue": read("components/TitleBar.vue"),
      "components/chat/ChatHeader.vue": read("components/chat/ChatHeader.vue"),
      "components/NavRail.vue": read("components/NavRail.vue"),
      "layouts/ResponsiveLayout.vue": read("layouts/ResponsiveLayout.vue"),
      "components/conversation/ConversationListItem.vue": read("components/conversation/ConversationListItem.vue"),
      "components/ConversationList.vue": read("components/ConversationList.vue"),
      "components/SettingsWindow.vue": read("components/SettingsWindow.vue"),
      "components/LogViewer.vue": read("components/LogViewer.vue"),
      "components/chat/MessageComposer.vue": read("components/chat/MessageComposer.vue"),
      "components/settings/SettingsGroup.vue": read("components/settings/SettingsGroup.vue"),
    },
  };
}

test("SK-04：骨架几何全部由 style.css token 物化（骨架里没有第二套数字）", () => {
  const src = bootTokenSources();
  const issues = checkBootSkeletonTokens(src);
  assert.deepEqual(issues, [], issues.map((i) => i.message).join("\n"));

  // 分母自证：规则表非空、注入标记恰好在、每条规则的值都真能从 style.css 读到。
  assert.ok(BOOT_TOKEN_RULES.length >= 14, `规则数 ${BOOT_TOKEN_RULES.length} 太少`);
  assert.equal(src.skeletonCss.split(BOOT_TOKENS_MARKER).length - 1, 1);
  const built = buildBootTokens(src.styleCss);
  assert.deepEqual(built.missing, []);
  assert.equal(built.values["--boot-title-h"], "40px");
  assert.equal(built.values["--boot-row-h-desktop"], "62px");
});

test("SK-04 反例自证：骨架写回字面 px / 删 token / 真实组件不再引用 token，三种都必须红", () => {
  const src = bootTokenSources();

  // ① 骨架写回字面数字（这次是列表行高 62）。
  const literal = src.skeletonCss.replace(
    "height: var(--boot-row-h-desktop);",
    "height: 62px;",
  );
  assert.notEqual(literal, src.skeletonCss, "锚点没命中：.boot-row 的 height 变了形状");
  assert.ok(
    checkBootSkeletonTokens({ ...src, skeletonCss: literal }).some(
      (i) => i.message.includes("SK-04") && i.message.includes("字面 px"),
    ),
    "骨架写回 62px 必须红",
  );

  // ② style.css 删掉 token —— 构建会拿不到值（这里判「缺失」）。
  const noToken = src.styleCss.replace(/--gosslan-row-avatar:\s*42px;/, "");
  assert.notEqual(noToken, src.styleCss, "锚点没命中：--gosslan-row-avatar 的定义变了形状");
  assert.ok(
    checkBootSkeletonTokens({ ...src, styleCss: noToken }).some(
      (i) => i.message.includes("SK-04") && i.message.includes("--gosslan-row-avatar"),
    ),
    "删掉 token 必须红",
  );

  // ③ 真实组件改回私有数字 —— 骨架"同源"到一个没人用的变量，等于空转。
  const noConsumer = src.sources["components/ConversationList.vue"].replace(
    "h-[var(--gosslan-list-title-h)]",
    "h-[50px]",
  );
  assert.notEqual(noConsumer, src.sources["components/ConversationList.vue"], "锚点没命中：列表标题行的类名变了形状");
  assert.ok(
    checkBootSkeletonTokens({
      ...src,
      sources: { ...src.sources, "components/ConversationList.vue": noConsumer },
    }).some((i) => i.message.includes("SK-04") && i.message.includes("ConversationList.vue")),
    "真实组件不再引用 token 必须红",
  );

  // ④ 孤儿变量：骨架用了规则表里没有的 --boot-*（构建后是未定义值）。
  const orphan = src.skeletonCss.replace(BOOT_TOKENS_MARKER, `${BOOT_TOKENS_MARKER}\n.boot-x { height: var(--boot-nope); }`);
  assert.ok(
    checkBootSkeletonTokens({ ...src, skeletonCss: orphan }).some(
      (i) => i.message.includes("SK-04") && i.message.includes("--boot-nope"),
    ),
    "孤儿 --boot-* 必须红",
  );
});

// ---------------- CF-01：非活动窗口的第一击必须落到按钮上 ----------------

function windowSources() {
  const srcDir = join(import.meta.dirname, "..");
  const rustDir = join(srcDir, "..", "src-tauri", "src");
  const rustSources: string[] = [];
  const walk = (dir: string) => {
    for (const ent of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, ent.name);
      if (ent.isDirectory()) walk(p);
      // `*_tests.rs` 里提到的 `WebviewWindowBuilder::new(` 是字符串夹具，不是真建窗。
      else if (ent.name.endsWith(".rs") && !ent.name.endsWith("_tests.rs")) {
        rustSources.push(readFileSync(p, "utf8"));
      }
    }
  };
  walk(rustDir);
  return {
    confJson: readFileSync(join(srcDir, "..", "src-tauri", "tauri.conf.json"), "utf8"),
    rustSources,
  };
}

test("CF-01：所有窗口都接受非活动窗口的第一击（acceptFirstMouse / accept_first_mouse）", () => {
  const src = windowSources();
  const issues = checkAcceptFirstMouse(src);
  assert.deepEqual(issues, [], issues.map((i) => i.message).join("\n"));
  // 分母自证：主窗口配置与至少两处运行时建窗都真的被扫到了。
  assert.match(src.confJson, /"acceptFirstMouse":\s*true/);
  const builders = src.rustSources.reduce(
    (n, s) => n + (s.match(/WebviewWindowBuilder::new\(/g)?.length ?? 0),
    0,
  );
  assert.ok(builders >= 6, `分母不足：只扫到 ${builders} 处运行时建窗，期望 ≥6`);
});

test("CF-01 反例自证：配置改回 false / 删掉某扇窗的 accept_first_mouse 必须红", () => {
  const src = windowSources();

  const confOff = src.confJson.replace(/"acceptFirstMouse":\s*true/, '"acceptFirstMouse": false');
  assert.notEqual(confOff, src.confJson, "锚点没命中：tauri.conf.json 的 acceptFirstMouse 变了形状");
  assert.ok(
    checkAcceptFirstMouse({ ...src, confJson: confOff }).some(
      (i) => i.message.includes("CF-01") && i.message.includes("app.windows"),
    ),
    "主窗口 acceptFirstMouse=false 必须红",
  );

  const stripped = src.rustSources.map((s) => s.replace(/\s*\.accept_first_mouse\(true\)/, ""));
  assert.notDeepEqual(stripped, src.rustSources, "锚点没命中：Rust 里没有 .accept_first_mouse(true)");
  assert.ok(
    checkAcceptFirstMouse({ ...src, rustSources: stripped }).some(
      (i) => i.message.includes("CF-01") && i.message.includes("accept_first_mouse"),
    ),
    "删掉运行时窗口的 accept_first_mouse 必须红",
  );
});

// ---------------- CS：聊天输入区表面（背景动效白条回归） ----------------

function composerSources() {
  const srcDir = join(import.meta.dirname, "..");
  return {
    chatWindow: readFileSync(join(srcDir, "components", "ChatWindow.vue"), "utf8"),
    composer: readFileSync(join(srcDir, "components", "chat", "MessageComposer.vue"), "utf8"),
    styleCss: readFileSync(join(srcDir, "style.css"), "utf8"),
  };
}

test("CS-01/02：现树输入区外壳透明（与消息区同一整块）、输入卡圆角 22px 与 1px 描边恒定", () => {
  const { chatWindow, composer, styleCss } = composerSources();
  const issues = checkComposerSurface(chatWindow, composer, styleCss);
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

test("CS-01 反例自证：把外壳涂成实色 / 加分隔线 / 删实测让位 必须红", () => {
  const { chatWindow, composer, styleCss } = composerSources();
  // 2026-11-07 用户口径：输入区与消息区必须连成一块 —— 任何第二层底都要红。
  const painted = chatWindow.replace(
    "class=\"absolute inset-x-0 bottom-0 z-20 bg-transparent px-4 pt-2\"",
    "class=\"absolute inset-x-0 bottom-0 z-20 bg-[var(--gosslan-bg)] px-4 pt-2\"",
  );
  assert.notEqual(painted, chatWindow, "锚点没命中：输入区外壳的 class 变了形状");
  assert.ok(
    checkComposerSurface(painted, composer, styleCss).some((i) => i.message.includes("CS-01") && i.message.includes("第二层底")),
    "给外壳铺第二层底必须报 CS-01",
  );

  const divided = chatWindow.replace("bg-transparent px-4 pt-2", "bg-transparent border-t border-[var(--gosslan-divider)] px-4 pt-2");
  assert.notEqual(divided, chatWindow, "锚点没命中：输入区外壳缺 border-t 反例");
  assert.ok(
    checkComposerSurface(divided, composer, styleCss).some((i) => i.message.includes("CS-01") && i.message.includes("border-t")),
    "加分隔线必须报 CS-01",
  );

  const noReserve = chatWindow.replace(
    ":style=\"{ paddingBottom: composerH + 'px' }\"",
    ":style=\"{ paddingBottom: '80px' }\"",
  );
  assert.notEqual(noReserve, chatWindow, "锚点没命中：消息区 paddingBottom 绑定变了形状");
  assert.ok(
    checkComposerSurface(noReserve, composer, styleCss).some((i) => i.message.includes("CS-01") && i.message.includes("paddingBottom")),
    "把实测让位换回固定值必须报 CS-01",
  );
});

test("CS-02 反例自证：输入卡去掉 22px 圆角 / 圆角值漂回 10px / 缺 1px 描边必须红", () => {
  const { chatWindow, composer, styleCss } = composerSources();
  const noRadius = composer.replace("rounded-[var(--gosslan-radius-2xl)] border ", "border ");
  assert.notEqual(noRadius, composer, "锚点没命中：输入卡圆角类变了形状");
  assert.ok(
    checkComposerSurface(chatWindow, noRadius, styleCss).some((i) => i.message.includes("圆角")),
    "去掉圆角必须报 CS-02",
  );

  // 只删类名不够：值漂回 10px 也必须红（否则「22px 判据」是空的）。
  const drifted = styleCss.replace("--gosslan-radius-2xl: 22px;", "--gosslan-radius-2xl: 10px;");
  assert.notEqual(drifted, styleCss, "锚点没命中：--gosslan-radius-2xl 的定义变了形状");
  assert.ok(
    checkComposerSurface(chatWindow, composer, drifted).some((i) => i.message.includes("CS-02") && i.message.includes("22px")),
    "圆角 token 值漂回 10px 必须报 CS-02",
  );

  const noBorder = composer.replace(
    "rounded-[var(--gosslan-radius-2xl)] border border-[var(--gosslan-field-border)]",
    "rounded-[var(--gosslan-radius-2xl)]",
  );
  assert.notEqual(noBorder, composer, "锚点没命中：输入卡描边类变了形状");
  assert.ok(
    checkComposerSurface(chatWindow, noBorder, styleCss).some((i) => i.message.includes("描边")),
    "去掉 1px 描边必须报 CS-02",
  );
});

// ---------------- AC：不透明 chrome / float / modal 表面 ----------------
function opaqueChromeSources() {
  const srcDir = join(import.meta.dirname, "..");
  return {
    chatHeader: readFileSync(join(srcDir, "components", "chat", "ChatHeader.vue"), "utf8"),
    chatWindow: readFileSync(join(srcDir, "components", "ChatWindow.vue"), "utf8"),
    backToLatest: readFileSync(join(srcDir, "components", "chat", "BackToLatestButton.vue"), "utf8"),
    friendProfile: readFileSync(join(srcDir, "components", "FriendProfile.vue"), "utf8"),
    responsiveLayout: readFileSync(join(srcDir, "layouts", "ResponsiveLayout.vue"), "utf8"),
    messageItem: readFileSync(join(srcDir, "components", "MessageItem.vue"), "utf8"),
    conversationList: readFileSync(join(srcDir, "components", "ConversationList.vue"), "utf8"),
    searchDialog: readFileSync(join(srcDir, "components", "search", "ChatSearchDialog.vue"), "utf8"),
    settingsGroup: readFileSync(join(srcDir, "components", "settings", "SettingsGroup.vue"), "utf8"),
    dividerStrongUsers: collectVueFiles(srcDir)
      .filter((f) => readFileSync(f, "utf8").includes("--gosslan-divider-strong"))
      .map((f) => f.slice(srcDir.length + 1).replaceAll("\\", "/"))
      .join("\n"),
    styleCss: readFileSync(join(srcDir, "style.css"), "utf8"),
  };
}

test("AC-01..06：现树 chrome 面不透明、悬浮件走 surface-float、无硬编码纯白", () => {
  const issues = checkOpaqueChromeSurfaces(opaqueChromeSources());
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

// ---- AC-09..13（2026-11-05 第三轮）：sticky 条、搜索两列、设置卡片、移动 TabBar ----
test("AC-09 反例自证：sticky 条恢复透明或模糊必须红", () => {
  const src = opaqueChromeSources();
  for (const broken of [
    src.styleCss.replace(".gosslan-sticky-veil {\n  background: var(--gosslan-list);", ".gosslan-sticky-veil {\n  background: transparent;"),
    `${src.styleCss}\n.gosslan-sticky-veil { backdrop-filter: blur(8px); }\n`,
  ]) {
    assert.ok(checkOpaqueChromeSurfaces({ ...src, styleCss: broken }).some((i) => i.message.includes("AC-09")));
  }
});

test("AC-10 反例自证：字母分组条退回 list 实底必须红", () => {
  const src = opaqueChromeSources();
  const broken = src.conversationList.replace(
    "gosslan-sticky-veil sticky top-0",
    "bg-[var(--gosslan-list)] sticky top-0",
  );
  assert.notEqual(broken, src.conversationList, "锚点没命中：字母分组条类名变了");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, conversationList: broken }).some((i) => i.message.includes("AC-10")),
    "分组条退回实底必须报 AC-10",
  );
});

test("AC-11 反例自证：搜索对话框恢复旧玻璃类必须红", () => {
  const src = opaqueChromeSources();
  const broken = src.searchDialog.replace("surface-float gosslan-menu", "glass-3 gosslan-menu");
  assert.notEqual(broken, src.searchDialog, "锚点没命中：搜索菜单表面类变了");
  assert.ok(checkOpaqueChromeSurfaces({ ...src, searchDialog: broken }).some((i) => i.message.includes("AC-11")));
});

test("AC-12 反例自证：把设置卡片改成透明必须红", () => {
  const src = opaqueChromeSources();
  const broken = src.settingsGroup.replace("bg-[var(--gosslan-panel)]", "");
  assert.notEqual(broken, src.settingsGroup, "锚点没命中：SettingsGroup 的面板底色变了");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, settingsGroup: broken }).some((i) => i.message.includes("AC-12")),
    "设置卡片被改成透明必须报 AC-12",
  );
});

test("AC-13 反例自证：TabBar 丢掉 surface-chrome 必须红；旧开关不得复活", () => {
  const src = opaqueChromeSources();
  const noSurface = src.responsiveLayout.replace(
    "safe-bottom surface-chrome absolute",
    "safe-bottom absolute",
  );
  assert.notEqual(noSurface, src.responsiveLayout, "锚点没命中：TabBar 类名变了");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, responsiveLayout: noSurface }).some((i) => i.message.includes("AC-13")),
    "TabBar 丢掉不透明 chrome 档必须报 AC-13",
  );
  // M-7：`html[data-frost="off"]` 无入口已删除；谁把它加回 CSS 都必须红。
  const revived = `${src.styleCss}\nhtml[data-frost="off"] .frost { backdrop-filter: none; }\n`;
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, styleCss: revived }).some((i) => i.message.includes("data-frost")),
    "死开关复活必须报",
  );
});

test("AC-14 反例自证：分栏线退回发丝线 / 扩散到别处 / 动全站 token 必须红", () => {
  const src = opaqueChromeSources();
  const backToHairline = src.searchDialog.replace(
    "border-b border-[var(--gosslan-divider-strong)]",
    "border-b border-[var(--gosslan-divider)]",
  );
  const leaked = `${src.dividerStrongUsers}\ncomponents/settings/SettingsGroup.vue`;
  const globalDivider = src.styleCss.replace("--gosslan-divider: #eef0f3;", "--gosslan-divider: #8a94a6;");
  assert.notEqual(backToHairline, src.searchDialog, "锚点没命中：左列分隔线 token 变了");
  assert.notEqual(globalDivider, src.styleCss, "锚点没命中：全站发丝线定义变了");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, searchDialog: backToHairline }).some((i) =>
      i.message.includes("AC-14"),
    ),
    "分栏线退回发丝线必须报 AC-14",
  );
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, dividerStrongUsers: leaked }).some((i) => i.message.includes("AC-14")),
    "强分隔线扩散到别的组件必须报 AC-14",
  );
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, styleCss: globalDivider }).some((i) => i.message.includes("AC-14")),
    "改全站发丝线必须报 AC-14",
  );
});

test("AC-15 反例自证：摘掉 pane-under-chat / 改回 visible / 删延迟 / 只改一边镜像 必须红", () => {
  const src = opaqueChromeSources();
  const noClass = src.responsiveLayout.replace("pane-under-chat'", "''");
  const halfMirror = src.responsiveLayout.replace(
    "mobileView === 'chat' || favoritesOpen\n            ? 'pane-under-chat'",
    "mobileView === 'chat'\n            ? 'pane-under-chat'",
  );
  const underRule = src.styleCss.match(/html\.is-mobile\s*\.pane-under-chat\s*\{[\s\S]*?\}/)?.[0] || "";
  const toVisible = src.styleCss.replace(
    underRule,
    underRule.replace("visibility: hidden;", "visibility: visible;"),
  );
  const noDelay = src.styleCss.replace(
    "transition-delay: 0s, var(--gosslan-duration), 0s;",
    "transition-delay: 0s, 0s, 0s;",
  );
  assert.notEqual(noClass, src.responsiveLayout, "锚点没命中：`pane-under-chat` 的类名绑定变了");
  assert.notEqual(halfMirror, src.responsiveLayout, "锚点没命中：列表的镜像条件变了");
  assert.notEqual(toVisible, src.styleCss, "锚点没命中：`visibility` 那行变了");
  assert.notEqual(noDelay, src.styleCss, "锚点没命中：visibility 的延迟那行变了");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, responsiveLayout: noClass }).some((i) => i.message.includes("AC-15")),
    "摘掉 `pane-under-chat`（=退回穿透缺陷）必须报 AC-15",
  );
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, responsiveLayout: halfMirror }).some((i) =>
      i.message.includes("AC-15"),
    ),
    "只改列表/主区一边的判据必须报 AC-15",
  );
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, styleCss: toVisible }).some((i) => i.message.includes("AC-15")),
    "把 `visibility: hidden` 改回 visible 必须报 AC-15",
  );
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, styleCss: noDelay }).some((i) => i.message.includes("AC-15")),
    "删掉 visibility 的延迟（吃掉 push/pop 视差）必须报 AC-15",
  );
});

test("AC-15 反例自证②：转场裁剪是第二层判据，删/改/颠倒顺序都必须红", () => {
  const src = opaqueChromeSources();
  const noParallaxClass = src.responsiveLayout.replace("paneAnimate ? 'pane-parallax ' : ''", "''");
  const instantParallax = src.responsiveLayout.replace(
    "paneAnimate ? 'pane-parallax ' : ''",
    "'pane-parallax '",
  );
  const noClip = src.styleCss.replace(
    "  clip-path: inset(0 70% 0 0);\n",
    "",
  );
  const wrongRatio = src.styleCss.replace("clip-path: inset(0 70% 0 0);", "clip-path: inset(0 30% 0 0);");
  const noParallaxRule = src.styleCss.replace("html.is-mobile .pane-parallax {", "html.is-mobile .pane-parallax-off {");
  const reordered = (() => {
    const under = src.styleCss.match(/html\.is-mobile\s*\.pane-under-chat\s*\{[\s\S]*?\}/)?.[0] || "";
    const parallax = src.styleCss.match(/html\.is-mobile\s*\.pane-parallax\s*\{[\s\S]*?\}/)?.[0] || "";
    if (!under || !parallax) return src.styleCss;
    return src.styleCss.replace(parallax, "__PARALLAX__").replace(under, `${under}\n${parallax}`).replace("__PARALLAX__\n", "");
  })();
  assert.notEqual(noParallaxClass, src.responsiveLayout, "锚点没命中：`pane-parallax` 的类名绑定变了");
  assert.notEqual(instantParallax, src.responsiveLayout, "锚点没命中：`pane-parallax` 的 paneAnimate 门控变了");
  assert.notEqual(noClip, src.styleCss, "锚点没命中：`.pane-under-chat` 的 clip-path 那行变了");
  assert.notEqual(wrongRatio, src.styleCss, "锚点没命中：裁剪比例不是 70%");
  assert.notEqual(noParallaxRule, src.styleCss, "锚点没命中：`.pane-parallax` 规则名变了");
  assert.notEqual(reordered, src.styleCss, "锚点没命中：两条规则顺序没被换动（构造失败）");
  const ac15 = (s: { responsiveLayout?: string; styleCss?: string }) =>
    checkOpaqueChromeSurfaces({ ...src, ...s }).some((i) => i.message.includes("AC-15"));
  assert.ok(ac15({ responsiveLayout: noParallaxClass }), "摘掉 `pane-parallax`（=转场期间整片透出）必须报 AC-15");
  assert.ok(ac15({ responsiveLayout: instantParallax }), "`pane-parallax` 不跟 `paneAnimate` 必须报 AC-15");
  assert.ok(ac15({ styleCss: noClip }), "删掉 `.pane-under-chat` 的裁剪必须报 AC-15");
  assert.ok(ac15({ styleCss: wrongRatio }), "裁剪比例不是 70%（与 −30% 平移不互补）必须报 AC-15");
  assert.ok(ac15({ styleCss: noParallaxRule }), "删掉 `.pane-parallax` 规则（裁剪没有 0 端）必须报 AC-15");
  assert.ok(ac15({ styleCss: reordered }), "把 `.pane-parallax` 排到 `.pane-under-chat` 之后（0 端覆盖裁剪档）必须报 AC-15");
});

test("AC-01 反例自证：把顶部栏的 ambient 画布类加回来必须红", () => {
  const src = opaqueChromeSources();
  const reverted = src.chatHeader.replace(
    'class="flex shrink-0 items-center justify-between',
    'class="ambient-canvas-child flex shrink-0 items-center justify-between',
  );
  assert.notEqual(reverted, src.chatHeader, "锚点没命中：ChatHeader 顶栏类名变了形状");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, chatHeader: reverted }).some(
      (i) => i.message.includes("AC-01") && i.message.includes("ambient"),
    ),
    "顶部栏恢复 ambient 画布类必须报 AC-01",
  );
});

test("AC-06 反例自证：把某处改回 `bg-[#fff]` 必须红（用户点名的纯白写法）", () => {
  const src = opaqueChromeSources();
  const reverted = src.chatHeader.replace(
    'class="flex shrink-0',
    'class="bg-[#fff] flex shrink-0',
  );
  assert.notEqual(reverted, src.chatHeader, "锚点没命中：ChatHeader 顶栏类名变了形状");
  const issues = checkOpaqueChromeSurfaces({ ...src, chatHeader: reverted });
  assert.ok(
    issues.some((i) => i.message.includes("AC-06") && i.message.includes("bg-[#fff]")),
    `期望 AC-06 因 bg-[#fff] 报红，实际：${JSON.stringify(issues)}`,
  );
});

test("AC-03 反例自证：把「回到最新」改回面板实底必须红", () => {
  const src = opaqueChromeSources();
  const reverted = src.backToLatest.replace(
    'class="surface-float absolute bottom-4',
    'class="absolute bottom-4 border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] shadow-lg',
  );
  assert.notEqual(reverted, src.backToLatest, "锚点没命中：BackToLatestButton 类名变了形状");
  assert.ok(
    checkOpaqueChromeSurfaces({ ...src, backToLatest: reverted }).some(
      (i) => i.message.includes("AC-03") && i.message.includes("surface-float"),
    ),
    "悬浮件丢掉不透明 float 档必须报 AC-03",
  );
});

test("AC-07 反例自证：把「新的朋友」页头的 ambient 类加回来必须红", () => {
  const src = opaqueChromeSources();
  const reverted = src.responsiveLayout.replace(
    'class="flex shrink-0 items-center border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-chat)] px-4"',
    'class="ambient-canvas-child flex shrink-0 items-center border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-chat)] px-4"',
  );
  assert.notEqual(reverted, src.responsiveLayout, "锚点没命中：新的朋友页头类名变了形状");
  const issues = checkOpaqueChromeSurfaces({ ...src, responsiveLayout: reverted });
  assert.ok(
    issues.some((i) => i.message.includes("AC-07")),
    `期望 AC-07 报红，实际：${JSON.stringify(issues)}`,
  );
});

test("AC-08 反例自证：把时间分割线的 ambient 条件类加回来必须红", () => {
  const src = opaqueChromeSources();
  const reverted = src.messageItem.replace(
    '      data-time-divider\n',
    '      data-time-divider\n      :class="tintOn ? \'\' : \'ambient-canvas-child\'"\n',
  );
  assert.notEqual(reverted, src.messageItem, "锚点没命中：MessageItem 时间分割线变了形状");
  const issues = checkOpaqueChromeSurfaces({ ...src, messageItem: reverted });
  assert.ok(
    issues.some((i) => i.message.includes("AC-08") && i.message.includes("showTimeDivider")),
    `期望 AC-08 报红，实际：${JSON.stringify(issues)}`,
  );
});

/**
 * AM-09 全库扫描：`v-press-ripple` 只许出现在主按钮、危险主按钮与发送键。
 * 为什么不是"逐个点按钮验一遍"：全站按钮都起涟漪仍能通过任何单点判据，
 * 而用户明确要求"不要给所有按钮"（廉价特效）。这里钉的是**接线面**，
 * 多接一处（哪怕是次要图标键）就该报红。
 */
test("AM-09：v-press-ripple 只挂在主按钮与发送键", () => {
  const srcDir = join(import.meta.dirname, "..");
  const allowed = new Set([
    "components/ui/PrimaryBtn.vue",
    "components/ui/DangerBtn.vue",
    "components/chat/MessageComposer.vue",
  ]);
  const hits: string[] = [];
  for (const f of collectVueFiles(srcDir)) {
    const rel = f.slice(srcDir.length + 1).replaceAll("\\", "/");
    if (/v-press-ripple/.test(readFileSync(f, "utf8"))) hits.push(rel);
  }
  assert.deepEqual(hits.sort(), [...allowed].sort(),
    `涟漪只许挂在这三处；实际：${hits.join(", ")}`);
});

// ---------------- IP-01 内容图容器：圆角裁剪面贴住内容角（三处共用一条判据） ----------------
// 用户 2026-11-05：收藏页的图片预览四个圆角是黑的。根因是元素框比内容框大
// （w-full + object-contain），rounded 的裁剪面离内容角几百像素 ⇒ 源图字节里
// 自带的近黑垫底原样露出来。判据钉的就是这个形状：裁剪面必须贴住内容角、且不许写死深色垫底。
//
// 四处同形（用户 2026-11-05 裁决「同形缺陷一起修，守卫扩到三处」；
// 2026-12-31 笔记图片预览改走全局灯箱后，阅读/编辑缩略同形，扩到四处）：
// 收藏详情图 / 笔记缩略图 / 合并记录弹窗的图片项 / 消息流图片气泡。

// 每处给两对锚点：①「怎么改回违规的 w-full」②「圆角类是哪一个」。
// 锚点必须逐处写死，不能共用一个 —— 三处的 class 排布本来就不同（气泡没有 `mx-auto`，
// 它的竖直居中在外框的 flex 上），共用锚点会让反例在某一处静默空转。
const CONTAIN_IMG_SITES = [
  {
    name: "FavoritePanel.vue",
    file: join(import.meta.dirname, "..", "components", "FavoritePanel.vue"),
    contain: 2,
    radius: "rounded-[var(--gosslan-radius-lg)] ",
    toFull: ["mx-auto block ", "block w-full "],
  },
  {
    name: "NoteEditor.vue",
    file: join(import.meta.dirname, "..", "components", "NoteEditor.vue"),
    contain: 1,
    radius: ["rounded-[var(--gosslan-radius-md)] object-contain", "object-contain"],
    toFull: ["block max-h-36 max-w-full ", "block max-h-36 w-full "],
  },
  {
    name: "MergeCardModal.vue",
    file: join(import.meta.dirname, "..", "components", "message", "MergeCardModal.vue"),
    contain: 1,
    radius: "rounded-[var(--gosslan-radius-lg)] ",
    toFull: ["mx-auto block ", "block w-full "],
  },
  {
    name: "MessageImageBubble.vue",
    file: join(import.meta.dirname, "..", "components", "message", "MessageImageBubble.vue"),
    contain: 1,
    radius: "rounded-[var(--gosslan-bubble-radius)] ",
    toFull: ["block max-w-full ", "block w-full max-w-full "],
  },
] as const;

test("IP-01 现树：四处内容图都贴住内容角、无字面深色垫底", () => {
  const problems: string[] = [];
  for (const site of CONTAIN_IMG_SITES) {
    const issues = checkContainImageClip(readFileSync(site.file, "utf8"), site.name, site.contain);
    for (const i of issues) problems.push(`${i.line} ${site.name} ${i.message}`);
  }
  assert.deepEqual(problems, [], problems.join("\n"));
});

test("IP-01 反例自证：四处各塞回 `w-full`、各删圆角，八条必须逐条红", () => {
  for (const site of CONTAIN_IMG_SITES) {
    const src = readFileSync(site.file, "utf8");

    const withFull = src.replace(site.toFull[0], site.toFull[1]);
    assert.notEqual(withFull, src, `${site.name}：锚点没命中（\`${site.toFull[0]}\` 变了），反例是空转的`);
    const fullIssues = checkContainImageClip(withFull, site.name, site.contain);
    assert.ok(
      fullIssues.some((i) => i.message.includes("`w-full`")),
      `${site.name}：期望因 w-full 报红，实际：${JSON.stringify(fullIssues)}`,
    );

    const radiusFrom = Array.isArray(site.radius) ? site.radius[0] : site.radius;
    const radiusTo = Array.isArray(site.radius) ? site.radius[1] : "";
    const noRadius = src.replace(radiusFrom, radiusTo);
    assert.notEqual(noRadius, src, `${site.name}：锚点没命中（${radiusFrom} 变了），反例是空转的`);
    const radiusIssues = checkContainImageClip(noRadius, site.name, site.contain);
    assert.ok(
      radiusIssues.some((i) => i.message.includes("缺 `rounded-")),
      `${site.name}：期望因缺圆角报红，实际：${JSON.stringify(radiusIssues)}`,
    );
  }
});

test("IP-01 反例自证：把垫底写成 `bg-black` / `rgba(0,0,0,.4)` 必须红", () => {
  const src = readFileSync(CONTAIN_IMG_SITES[0].file, "utf8");
  for (const pad of ["bg-black", "bg-[rgba(0,0,0,0.4)]"]) {
    const mutated = src.replace("mx-auto block max-h-72 max-w-full cursor-zoom-in", `mx-auto block max-h-72 max-w-full cursor-zoom-in ${pad}`);
    assert.notEqual(mutated, src, `锚点没命中：预览 img 的 class 变了形状（${pad}）`);
    const issues = checkContainImageClip(mutated, "FavoritePanel.vue", 2);
    assert.ok(
      issues.some((i) => i.message.includes("字面深色")),
      `期望因 ${pad} 报红，实际：${JSON.stringify(issues)}`,
    );
  }
});

// ---------------- BT：「回到最新」位置必须恒定（2026-11-08 取代 11-06 的实测避让） ----------------
function backToLatestSources() {
  const srcDir = join(import.meta.dirname, "..");
  return {
    button: readFileSync(join(srcDir, "components", "chat", "BackToLatestButton.vue"), "utf8"),
  };
}

test("BT-01..04：现树里「回到最新」位置只由 bottomOffset 决定，热区/不可见态未变", () => {
  const issues = checkBackToLatestStable(backToLatestSources());
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

test("BT-01 反例自证：把跟随滚动位置的位移改回来必须红（用户报的跳动就是它）", () => {
  const src = backToLatestSources();
  // 复刻 11-06 的实现形状：滚动时按 avoidOffset 重算 bottom。
  const broken = src.button.replace(
    ':style="{ bottom: `calc(1rem + ${bottomOffset ?? 0}px)` }"',
    ':style="{ bottom: `calc(1rem + ${(bottomOffset ?? 0) + avoidOffset}px)` }"',
  );
  assert.notEqual(broken, src.button, "锚点没命中：:style 绑定那一行的形状变了");
  const issues = checkBackToLatestStable({ button: broken });
  assert.ok(
    issues.some((i) => i.message.includes("BT-01") && i.message.includes("avoidOffset")),
    `把动态位移改回来必须报 BT-01，实际：${JSON.stringify(issues)}`,
  );
});

test("BT-02 反例自证：把 bottomOffset 从 bottom 表达式里摘掉必须红", () => {
  const src = backToLatestSources();
  const broken = src.button.replace(
    'calc(1rem + ${bottomOffset ?? 0}px)',
    "calc(1rem + 0px)",
  );
  assert.notEqual(broken, src.button, "锚点没命中：bottom 表达式里的 bottomOffset 不见了");
  const issues = checkBackToLatestStable({ button: broken });
  assert.ok(
    issues.some((i) => i.message.includes("BT-02")),
    `摘掉 bottomOffset 必须报 BT-02，实际：${JSON.stringify(issues)}`,
  );
});

test("BT-03 反例自证：给出现动画叠一个 translate-y 必须红", () => {
  const src = backToLatestSources();
  const broken = src.button.replace(
    "gosslan-back-to-latest pointer-events-auto opacity-100",
    "gosslan-back-to-latest translate-y-1 pointer-events-auto opacity-100",
  );
  assert.notEqual(broken, src.button, "锚点没命中：可见态那一串 class 变了形状");
  const issues = checkBackToLatestStable({ button: broken });
  assert.ok(
    issues.some((i) => i.message.includes("BT-03")),
    `出现动画带位移必须报 BT-03，实际：${JSON.stringify(issues)}`,
  );
});

test("BT-04 反例自证：把扩热区写法加回来（::after）必须红", () => {
  const src = backToLatestSources();
  const broken = src.button.replace(
    "rounded-full text-[var(--gosslan-text)]",
    "rounded-full text-[var(--gosslan-text)] after:absolute after:inset-0",
  );
  assert.notEqual(broken, src.button, "锚点没命中：按钮本体 class 变了形状");
  const issues = checkBackToLatestStable({ button: broken });
  assert.ok(
    issues.some((i) => i.message.includes("BT-04")),
    `扩热区必须报 BT-04，实际：${JSON.stringify(issues)}`,
  );
});

// ---------------- ㊶ 设置分区卡片内边距只走三档类（2026-11-06） ----------------

/**
 * 用户报「关于那个卡片内边距比其它分区小」。
 * 实测四分区卡片行 padding 全是一组 12/16（"更紧"是单行 48 vs 双行 64 的行高错觉），
 * 真正散掉的只有 4 处自己写的 `px-4 py-2.5` / `p-4` / `px-3 py-3`。
 * 这条判据盯的是"不许再有卡片级散值"，而不是"数字必须等于 16" —— 后者一旦改了 token，
 * 判据会跟着假红；前者只守"必须消费同一来源"。
 */

/** 设置目录里全部 .vue（分母现数；空目录会让判据静默通过，所以必须断言份数）。 */
function settingsSectionFiles(): Array<{ name: string; src: string }> {
  const dir = new URL("../components/settings/", import.meta.url);
  const names = readdirSync(dir).filter((n) => n.endsWith(".vue")).sort();
  // 扫描域不能只盯 `components/settings/`：设置外壳（SettingsPanel / SettingsWindow 等）
  // 就在 components 根下，2026-11-07 审查 M-3 实测那里的 `px-4 py-3` 完全在视野外。
  const root = new URL("../components/", import.meta.url);
  const shellNames = readdirSync(root)
    .filter((n) => n.startsWith("Settings") && n.endsWith(".vue"))
    .sort();
  return [
    // fileURLToPath：Windows 上 URL.pathname 是 "/D:/..."，join 后 readdir/open 解析成
    // "D:\D:\..." 假路径（2026-11-18 Windows 实测）；POSIX 上与 pathname 等价。
    ...names.map((name) => ({ name, path: fileURLToPath(new URL(name, dir)) })),
    ...shellNames.map((name) => ({ name, path: fileURLToPath(new URL(name, root)) })),
  ].map(({ name, path }) => ({ name, src: readFileSync(path, "utf8") }));
}

test("㊶ 真实树：设置分区 0 处卡片级散值（分母现数）", () => {
  const files = settingsSectionFiles();
  assert.ok(files.length >= 17, `设置目录只扫到 ${files.length} 份 .vue —— 判据可能扫错了目录`);
  const offenders = files.flatMap((f) =>
    findRawCardPadding(f.src).map((i) => `${f.name}:${i.line} ${i.message.split("——")[0]}`),
  );
  assert.deepEqual(offenders, [], offenders.join("\n"));
});

test("㊶ 反例自证：写回 `px-4 py-3` 必须命中（不许空转）", () => {
  const broken = '<div class="flex flex-wrap items-center px-4 py-3">x</div>';
  const hits = findRawCardPadding(broken);
  assert.equal(hits.length, 2, `必须分别命中 px-4 / py-3，实际：${JSON.stringify(hits)}`);
  assert.ok(hits.some((h) => h.message.includes("px-4")), "px-4 必须是冲突点");
  assert.ok(hits.some((h) => h.message.includes("py-3")), "py-3 必须是冲突点");
});

test("㊶ 反例自证：`p-4` / `px-4 py-2.5` / `px-3 py-3` 三种真实历史写法都必须红", () => {
  for (const cls of ["p-4", "px-4 py-2.5", "px-3 py-3", "p-3"]) {
    const hits = findRawCardPadding(`<div class="${cls}">x</div>`);
    assert.ok(hits.length > 0, `历史散值「${cls}」必须命中，实际 0 命中`);
  }
});

test("㊶ 反例自证：任意值 / 单轴拆写 / `!` 前缀都不能绕过（2026-11-07 审查 M-2）", () => {
  for (const cls of ["p-[16px]", "pt-4 pb-4", "!p-4", "px-[16px]", "pl-[12px]"]) {
    const hits = findRawCardPadding(`<div class="${cls}">x</div>`);
    assert.ok(hits.length > 0, `「${cls}」必须命中，实际 0 命中（旧正则的空转点）`);
  }
  // 反向：token 消费写法与控件级任意值必须放行，别把「挡住空转」变成「一律报红」。
  for (const cls of ["p-[var(--gosslan-card-pad)]", "py-[var(--gosslan-card-pad-inset)]", "p-[6px]", "px-[10px]"]) {
    assert.deepEqual(findRawCardPadding(`<div class="${cls}">x</div>`), [], `「${cls}」是合规写法，不该报`);
  }
});

test("㊶ 不误伤：控件级 padding（px-3 py-1.5 / p-2 / px-2.5 py-1）放行", () => {
  const ok = `<div class="px-3 py-1.5">a</div><button class="p-2">b</button><span class="px-2.5 py-1">c</span>`;
  assert.deepEqual(findRawCardPadding(ok), []);
});

test("㊶ 注释里的示例不算真用法（剥注释但保留行号）", () => {
  const commented = `<!-- 旧写法：<div class="px-4 py-3"> -->\n<div class="settings-card-row">x</div>`;
  assert.deepEqual(findRawCardPadding(commented), []);
});

test("㊶ 三档类与 token 只有一个来源：style.css 定义 + 组件真的在消费", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  // 2026-11-07 第三轮按 VS Code compact 整档收紧：16→12、12→8（依据见 style.css"密度刻度"段）。
  // 判据跟着换挡，不是放宽：老值 16 现在判红，取值仍只有一个来源。
  assert.match(css, /--gosslan-card-pad:\s*12px/, "卡片行标准值必须是 12px（compact 档）");
  assert.match(css, /--gosslan-card-pad-inset:\s*8px/, "内嵌块档必须是 8px（compact 档）");
  assert.match(css, /--gosslan-group-caption-inset:\s*4px/, "分组标题缩进必须是 4px（space-4）");
  assert.match(
    css,
    /\.settings-card-row\s*\{\s*padding:\s*var\(--gosslan-card-pad\)/,
    "`.settings-card-row` 必须直接吃 token，不许写第二份数字",
  );
  assert.match(
    css,
    /\.settings-card-inset\s*\{\s*padding:\s*var\(--gosslan-card-pad-inset\)/,
    "`.settings-card-inset` 必须直接吃 token",
  );
  assert.match(
    css,
    /\.settings-group-caption\s*\{\s*padding-left:\s*var\(--gosslan-group-caption-inset\)/,
    "`.settings-group-caption` 必须直接吃 token",
  );

  const row = readFileSync(new URL("../components/settings/SettingsRow.vue", import.meta.url), "utf8");
  assert.match(row, /class="settings-card-row/, "SettingsRow 必须消费卡片行 token（分区的新行默认走它）");
  const group = readFileSync(new URL("../components/settings/SettingsGroup.vue", import.meta.url), "utf8");
  assert.match(group, /settings-group-caption/, "分组标题/脚注必须消费缩进 token");
});

// ---------------- ㊷ 输入承载面必须有可见边框（2026-11-06） ----------------

/**
 * 用户报「暗色 + 玻璃 + 浮动背景全开时看不到群管理输入框」。
 * 根因不是特效，是输入面 `border-transparent` + 填充与背景差 1.04（暗）/1.11（亮）。
 * 这条判据盯"输入面有没有 field-border 这一档边框"，与 tokenContrast 的 3.0 契约配套：
 * 前者防写法回退，后者防颜色被悄悄调回接近背景。
 */

/** 递归收集 src/components 下所有 .vue（分母现数：扫不到 0 份就说明扫错了）。 */
function allComponentFiles(): Array<{ name: string; src: string }> {
  // fileURLToPath：Windows 上 .pathname 是 "/D:/..."，readdirSync 会解析成 "D:\D:\..."（POSIX 等价）。
  const root = fileURLToPath(new URL("../components/", import.meta.url));
  const names = (readdirSync(root, { recursive: true }) as string[])
    .filter((n) => n.endsWith(".vue"))
    .sort();
  return names.map((name) => ({ name, src: readFileSync(join(root, name), "utf8") }));
}

test("㊷ 真实树：所有输入承载面都有可见边框（0 处透明）", () => {
  const files = allComponentFiles();
  assert.ok(files.length > 100, `组件目录只扫到 ${files.length} 份 .vue —— 判据可能扫错了目录`);
  // 2026-12-17 统一输入框：输入面改挂 `.gosslan-field` 语义类（底色/边框/状态由 style.css 一处提供）。
  // 分母口径跟着锚点一起搬（旧写法 bg-[var(--gosslan-field)] 仍计入）。
  const fieldFiles = files.filter(
    (f) => f.src.includes("bg-[var(--gosslan-field)]") || /\bgosslan-field\b/.test(f.src),
  );
  assert.ok(fieldFiles.length >= 10, `只有 ${fieldFiles.length} 份文件用到 field 输入面 —— 输入面清单变少了，先确认不是判据空转`);
  const offenders = files.flatMap((f) =>
    findTransparentFieldBorder(f.src).map((i) => `${f.name}:${i.line} ${i.message.slice(0, 40)}`),
  );
  assert.deepEqual(offenders, [], offenders.join("\n"));

  // `.gosslan-field` 自己的基础规则必须是实色边框 + field 底（否则语义类化以后边界判据在扫空气）。
  const fieldBaseProblems = (cssText: string) => {
    const out: string[] = [];
    const base = /\.gosslan-field\s*\{([^}]*)\}/.exec(cssText)?.[1] ?? "";
    if (!base) return ["找不到 `.gosslan-field` 基础规则"];
    if (!/border:\s*1px solid var\(--gosslan-field-border\)/.test(base)) {
      out.push(".gosslan-field 缺少 1px field-border 边框");
    }
    if (!/background-color:\s*var\(--gosslan-field\)/.test(base)) {
      out.push(".gosslan-field 缺少 field 底色");
    }
    return out;
  };
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(fieldBaseProblems(css), [], fieldBaseProblems(css).join("\n"));
  const guttedCss = css.replace(
    /(\.gosslan-field\s*\{[^}]*?)border:\s*1px solid var\(--gosslan-field-border\);/,
    "$1border: 1px solid transparent;",
  );
  assert.notEqual(guttedCss, css, "反例锚点没命中：`.gosslan-field` 边框写法变了");
  assert.ok(fieldBaseProblems(guttedCss).length >= 1, "把 `.gosslan-field` 边框改透明后判据仍绿 ⇒ 这条在空转");
});

test("㊷ 反例自证：border-transparent / 弱 border 必须变成 3 条红", () => {
  const transparent = `<input class="border border-transparent bg-[var(--gosslan-field)]" />`;
  const weak = `<input class="border border-[var(--gosslan-border)] bg-[var(--gosslan-field)]" />`;
  const none = `<div class="bg-[var(--gosslan-field)] px-3"></div>`;
  assert.equal(findTransparentFieldBorder(transparent).length, 1, "border-transparent 必须命中");
  assert.equal(findTransparentFieldBorder(weak).length, 1, "--gosslan-border 弱档必须命中");
  assert.equal(findTransparentFieldBorder(none).length, 1, "完全没有边框也必须命中");
  assert.match(findTransparentFieldBorder(transparent)[0].message, /边框透明/, "报错要指出透明边框");
});

test("㊷ 合法写法放行：border 或 ring 走 field-border", () => {
  const bordered = `<input class="border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)]" />`;
  const ringed = `<div class="ring-1 ring-[var(--gosslan-field-border)] bg-[var(--gosslan-field)]"></div>`;
  assert.deepEqual(findTransparentFieldBorder(bordered), []);
  assert.deepEqual(findTransparentFieldBorder(ringed), []);
});

// ---------------- PH-01 占位符颜色只走 token + 顶层兜底规则（2026-11-06） ----------------

/**
 * 用户报「特效全开信息可读性下降」时量到的同族缺陷：亮色字段底上的占位符 2.21:1。
 * 根因不是某个组件写错，而是**全仓没有顶层 `::placeholder` 规则** —— 只有 12 处散落 token 类，
 * 其余输入框落回 UA 灰。所以判据必须两条一起：写法（每个 `placeholder:text-*` 都是 token）
 * 与兜底（顶层规则存在且完整）。只钉其中一条都会留下一条能绕过的路径。
 */

test("PH-01 真实树：所有占位符类都是 token，且顶层兜底规则存在", () => {
  const files = allComponentFiles();
  assert.ok(files.length > 100, `组件目录只扫到 ${files.length} 份 .vue —— 判据可能扫错了目录`);
  // 2026-12-17 起多数输入统一挂 `.gosslan-field`（不再逐处写 placeholder:text-*），
  // 分母改数「带输入元素的文件」，确保占位符兜底真的覆盖到输入面而不是扫空气。
  const inputOwners = files.filter((f) => /<(?:input|textarea)\b/.test(f.src));
  assert.ok(inputOwners.length >= 5, `只有 ${inputOwners.length} 份文件带输入元素 —— 判据分母塌了`);
  const offenders = files.flatMap((f) =>
    findRawPlaceholderColor(f.src).map((i) => `${f.name}:${i.line} ${i.message.slice(0, 40)}`),
  );
  assert.deepEqual(offenders, [], offenders.join("\n"));

  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(
    findMissingPlaceholderRule(css),
    [],
    "style.css 缺少顶层 input::placeholder / textarea::placeholder 兜底规则（PH-01）",
  );
  assert.match(css, /input::placeholder[^}]*textarea::placeholder/s, "兜底规则必须同时覆盖 input 与 textarea");
});

test("PH-01 反例自证：写死 UA 灰 / 去 token 必须变红", () => {
  const uaHex = `<input class="placeholder:text-[#9ca3af]" />`;
  const text2 = `<input class="placeholder:text-[var(--gosslan-text-2)]" />`;
  assert.equal(findRawPlaceholderColor(uaHex).length, 1, "写死 UA 灰 #9ca3af 必须命中");
  assert.equal(findRawPlaceholderColor(text2).length, 1, "占位符借用 text-2 也必须命中（两者观感不同档）");
  assert.match(findRawPlaceholderColor(uaHex)[0].message, /2\.21:1/, "报错要给出可复现的失败读数");
});

test("PH-01 反例自证：兜底规则缺失 / 少覆盖 / 缺 opacity 都必须变红", () => {
  const missing = `:root { --x: 0; }`;
  const onlyInput = `input::placeholder { color: var(--gosslan-placeholder); opacity: 1; }`;
  const noOpacity = `input::placeholder, textarea::placeholder { color: var(--gosslan-placeholder); }`;
  const nested = `@media (min-width: 1px) { input::placeholder, textarea::placeholder { color: var(--gosslan-placeholder); opacity: 1; } }`;
  assert.match(findMissingPlaceholderRule(missing)[0]?.message ?? "", /找不到顶层/, "完全缺失必须命中");
  assert.equal(findMissingPlaceholderRule(onlyInput).length, 1, "只覆盖 input 必须命中");
  assert.equal(findMissingPlaceholderRule(noOpacity).length, 1, "缺 opacity:1 必须命中");
  assert.equal(findMissingPlaceholderRule(nested).length, 1, "写进 @media 不算全局兜底");
});

test("PH-01 合法写法放行：token 类 / 不写类 / 完整顶层规则", () => {
  const token = `<input class="placeholder:text-[var(--gosslan-placeholder)]" />`;
  const none = `<input class="text-body" />`;
  const goodCss = `input::placeholder, textarea::placeholder { color: var(--gosslan-placeholder); opacity: 1; }`;
  assert.deepEqual(findRawPlaceholderColor(token), []);
  assert.deepEqual(findRawPlaceholderColor(none), []);
  assert.deepEqual(findMissingPlaceholderRule(goodCss), []);
});

// ---------------- SC-01 滚动留白：有/无滚动条宽度与居中必须一致（2026-11-07） ----------------

/**
 * 用户 2026-11-07 补正：设置里「关于」比别的分区窄，根因是**滚动条占位**
 * ——「有滚动条 / 没有滚动条应该是一样的宽度」。
 *
 * 这条判据守三件事（合并原 ⑦「焦点环被左边界裁切 + 有滚动条时内容偏左」）：
 * 1. 全局滚动容器口径必须覆盖 `overflow-y-auto` / `overflow-auto` / `overflow-y-scroll`，
 *    且 `.scrollbar-both` 必须是 `stable both-edges`（两侧同宽才不偏）。
 * 2. **禁止**宽度补偿 hack：`pr-[var(--gosslan-scroll-gutter)]` / `-mr-[…]`，
 *    以及 `scrollbar-width` / `scrollbar-color` 覆盖（会切回 overlay 滚动条，宽度又变了）。
 * 3. 焦点环一律 `ring-inset`：外扩环在 `overflow` 容器里必然被左/右边界裁掉一边。
 */

const SCROLL_BASE = ".overflow-y-auto,\n.overflow-auto,\n.overflow-y-scroll {";

/** 扫 src 下全部 .vue（SC-01 自己的遍历，别依赖别段落的 helper）。 */
function scrollSurfaceFiles(): Array<{ name: string; src: string }> {
  const out: Array<{ name: string; src: string }> = [];
  const walk = (dir: URL) => {
    for (const ent of readdirSync(dir, { withFileTypes: true })) {
      const url = new URL(ent.name, dir);
      if (ent.isDirectory()) {
        if (ent.name === "node_modules" || ent.name.startsWith(".")) continue;
        walk(new URL(`${ent.name}/`, dir));
      } else if (ent.name.endsWith(".vue")) {
        out.push({ name: url.pathname, src: readFileSync(url, "utf8") });
      }
    }
  };
  walk(new URL("../", import.meta.url));
  return out;
}

/**
 * 去注释（判据读的是**代码**，不是注释里的字面量）。
 *
 * 为什么必须去：gutter 口径退役后，CSS/模板里仍会**提到** `scrollbar-gutter`（说明它为什么退役），
 * 不去注释就会被当成"还在用"而假红；反过来，真正写回去的也会被注释掩盖。
 */
function stripComments(src: string): string {
  return src.replace(/<!--[\s\S]*?-->/g, (m) => m.replace(/[^\n]/g, " ")).replace(/\/\*[\s\S]*?\*\//g, (m) => m.replace(/[^\n]/g, " "));
}

/** CSS 侧缺项逐条报出；齐 → 空数组。 */
function findScrollGutterIssues(css: string): string[] {
  const at = css.indexOf(SCROLL_BASE);
  if (at < 0) return ["找不到 `.overflow-y-auto/.overflow-auto/.overflow-y-scroll` 全局滚动口径"];
  const block = css.slice(at, css.indexOf("}", at));
  const issues: string[] = [];
  // 2026-11-20：滚动条改成 true overlay（OverlayScrollbars）⇒ **gutter 口径全部退役**。
  // 全局口径块现在只负责 overscroll-behavior；再写 scrollbar-gutter 会让内容凭空窄 8px，
  // 头部与内容就错开同一条竖线（用户 2026-11-20「缩进不舒服」）。
  if (/scrollbar-gutter/.test(block))
    issues.push("全局滚动口径里不许再有 `scrollbar-gutter`（overlay 滚动条不占布局宽度）");
  if (/\.scrollbar-both\b/.test(stripComments(css)))
    issues.push("`.scrollbar-both` 已退役（迁移后没有消费者：两侧留白改由 overlay 自然保证）");
  // 内容页那一档同样不许留 gutter（SC-02 负责对账，这里负责"别把它加回来"）。
  const contentBlock = /\.gosslan-scroll\s*\{([^}]*)\}/.exec(stripComments(css))?.[1] ?? "";
  if (/scrollbar-gutter/.test(contentBlock))
    issues.push("`.gosslan-scroll` 不许再有 `scrollbar-gutter`（overlay 滚动条不占位，留 gutter 内容会窄 8px）");
  return issues;
}

/** 源码侧的宽度补偿 hack / overlay 覆盖：逐条报出。 */
function findScrollHacks(src: string): string[] {
  const hits: string[] = [];
  const lines = src.split("\n");
  lines.forEach((ln, i) => {
    const trimmed = ln.trim();
    if (trimmed.startsWith("//") || trimmed.startsWith("*") || trimmed.startsWith("<!--")) return;
    if (ln.includes("gosslan-scroll-gutter")) hits.push(`第 ${i + 1} 行：滚动条宽度补偿 hack`);
    if (/scrollbar-(width|color)\s*:/.test(ln)) hits.push(`第 ${i + 1} 行：scrollbar-width/color 覆盖`);
  });
  return hits;
}

/** 焦点环没写 ring-inset 的地方（外扩环会被 overflow 容器裁掉）。 */
function findOutsetFocusRings(src: string): number[] {
  const stripped = src.replace(/<!--[\s\S]*?-->/g, (m) => m.replace(/[^\n]/g, " "));
  const out: number[] = [];
  for (const m of stripped.matchAll(/class="([^"]*)"/g)) {
    const tokens = m[1].split(/\s+/);
    if (!tokens.some((t) => t.startsWith("focus-visible:ring-"))) continue;
    // ring-0 / ring-offset / ring-primary 之类不产生外扩；只有 ring-<宽度> 才需要 inset。
    const hasRing = tokens.some((t) => /^focus-visible:ring-(1|2|4|8|\[)/.test(t));
    if (!hasRing) continue;
    if (!tokens.includes("focus-visible:ring-inset")) {
      out.push(stripped.slice(0, m.index ?? 0).split("\n").length);
    }
  }
  return out;
}

test("SC-01 真实树：全局滚动口径齐备，且没有任何宽度补偿 hack", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(findScrollGutterIssues(css), [], findScrollGutterIssues(css).join("\n"));
  const files = scrollSurfaceFiles();
  const hacks = files.flatMap((f) => findScrollHacks(f.src).map((h) => `${f.name}:${h}`));
  assert.deepEqual(hacks, [], `滚动容器又用了宽度补偿/overlay 覆盖：\n${hacks.join("\n")}`);
  console.log(`· SC-01 分母：扫 ${files.length} 份 .vue，宽度补偿 hack 0 处`);
});

test("SC-01 真实树：设置/日志/群任务/会话/搜索/收藏/转发/成员都走统一滚动容器", () => {
  const mustHave = [
    "../components/SettingsWindow.vue",
    "../components/SettingsPanel.vue",
    "../components/BaseModal.vue",
    "../components/LogViewer.vue",
    "../components/GroupTasksBoard.vue",
    "../components/search/ChatSearchDialog.vue",
    "../components/FavoritePanel.vue",
    "../components/message/ForwardModal.vue",
    "../components/GroupFilesPanel.vue",
    "../components/AddFriendModal.vue",
    "../components/RemindAudienceDialog.vue",
  ];
  for (const rel of mustHave) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8");
    // 2026-11-20 起全仓滚动区统一走 <OverlayScroll>（true overlay：轨道透明、hover 才显、
    // **不占布局宽度**）。旧的 `.gosslan-scroll` / `.scrollbar-both`（scrollbar-gutter）口径退役 ——
    // 留着它内容盒会凭空少 8px，头部与内容就对不上同一条竖线。
    assert.ok(
      src.includes("<OverlayScroll"),
      `${rel} 的滚动容器必须用统一滚动容器 <OverlayScroll>（不许再挂 gutter 口径）`,
    );
    assert.ok(
      !/scrollbar-gutter|scrollbar-both/.test(stripComments(src)),
      `${rel} 不许再挂 scrollbar-gutter / .scrollbar-both（overlay 滚动条不占位）`,
    );
  }
});

/**
 * 已迁到统一滚动容器（OverlayScrollbars）的容器**不许**再挂 gutter 类。
 *
 * 为什么单列一条而不是把它从上面那份名单里删掉就算了：删掉等于这一格没人守，
 * 旧类被写回去（或干脆退回原生 `overflow-y-auto`）都不会红。这里钉两个方向：
 *   ① 必须用 `<OverlayScroll`（统一容器的唯一入口）；
 *   ② 不许出现 `scrollbar-gutter` / `.scrollbar-both` —— true overlay 一旦再留 gutter，
 *      右边距会重新比左边多 8px（用户 2026-11-20 报的就是这个）。
 * 会话列表 2026-11-20 迁移；消息列表的滚动容器是 `VirtualList` 本身，同一提交迁完。
 */
test("SC-01 真实树：已迁移的滚动容器走统一容器，且不再各自留 gutter", () => {
  const migrated = ["../components/ConversationList.vue", "../components/VirtualList.vue"];
  for (const rel of migrated) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8");
    assert.ok(src.includes("<OverlayScroll"), `${rel} 必须用统一滚动容器（ui/OverlayScroll.vue）`);
    assert.doesNotMatch(
      src,
      /scrollbar-gutter|scrollbar-both|scrollbar-width\s*:/,
      `${rel} 迁移后不许再挂 gutter / scrollbar-width（true overlay 不占布局宽度）`,
    );
  }
});

// ---------------- DE-02 文档数字 ↔ 代码 token 对账（2026-11-07） ----------------

/** 标准文档里的刻度表必须与 `style.css` 的 token 逐条相等；漂了就红（防止"文档一套、代码一套"）。 */
function findDocDrift(doc: string, css: string): string[] {
  const out: string[] = [];
  let counted = 0;
  const num = (name: string) => Number(css.match(new RegExp(`--gosslan-${name}:\\s*(\\d+)px`))?.[1]) || 0;
  const gutter = num("gutter");
  const track = num("scroll-track");
  for (const line of doc.split("\n")) {
    const m = line.match(/^\| `--gosslan-([a-z0-9-]+)` \| (\d+(?:px|%)) /);
    if (!m) continue;
    counted++;
    const [, name, value] = m;
    const cssVal = css.match(new RegExp(`--gosslan-${name}:\\s*(\\d+(?:px|%))`))?.[1];
    if (!cssVal) {
      // 派生 token 在 CSS 里是 var()/calc()，文档写的是"算出来的数"，按来源 token 对账。
      const derived = name === "scroll-gap" ? gutter : name === "scroll-inset" ? track + gutter : 0;
      if (derived && value === `${derived}px`) continue;
      out.push(`文档里的 \`--gosslan-${name}\` 在 style.css 里找不到，且不是可推导的派生值`);
    } else if (cssVal !== value) out.push(`\`--gosslan-${name}\`：文档 ${value} ≠ 代码 ${cssVal}`);
  }
  if (counted < 8) out.push(`只对账到 ${counted} 条（<8），判据可能空转`);
  return out;
}

test("DE-02 真实树：density-and-scroll.md 的刻度表与 style.css token 一致", () => {
  const doc = readFileSync(new URL("../../docs/design-language/density-and-scroll.md", import.meta.url), "utf8");
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(findDocDrift(doc, css), [], findDocDrift(doc, css).join("\n"));
});

test("DE-02 反例自证：把文档里的 card-pad 改回 16px 必须红", () => {
  const doc = readFileSync(new URL("../../docs/design-language/density-and-scroll.md", import.meta.url), "utf8");
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const drifted = doc.replace(
    "| `--gosslan-card-pad` | 12px |",
    "| `--gosslan-card-pad` | 16px |",
  );
  assert.notEqual(drifted, doc, "反例自证：文档锚点已漂，没替换到 card-pad 行");
  assert.ok(findDocDrift(drifted, css).length > 0, "文档数字与代码 token 不一致时必须命中");
});

// ---------------- SC-02 滚动条带 + 空隙（2026-11-07 第二轮） ----------------

/**
 * 用户实测第二轮：「右边又被裁切、和滚动条贴得太近」。
 * SC-01 只保证"有/无滚动条宽度一致"（gutter 的宽度**恰好等于滚动条自身**），
 * 内容右缘与滚动条带之间仍然是 0px 空隙 ⇒ 焦点环/hover 环外沿仍会压到滚动条上。
 *
 * SC-02 守结构本身：
 *   内容区 | 固定空隙 `--gosslan-scroll-gap` | 固定滚动条带 `--gosslan-scroll-track`
 * 1. 两枚 token 必须存在；`track` 与 `::-webkit-scrollbar { width }` 逐像素一致；
 * 2. `gap` 复用 `--gosslan-radius-sm`（不新造数值），且 `track + gap == --gosslan-card-pad`；
 * 3. `.gosslan-scroll` 必须同时写 `scrollbar-gutter: stable both-edges` 与
 *    `padding-inline: var(--gosslan-scroll-gap)`；
 * 4. 内容页滚动容器必须消费 `.gosslan-scroll`（不许各自补 padding）。
 */

function findScrollGapIssues(css: string): string[] {
  const issues: string[] = [];
  const block = /\.gosslan-scroll\s*\{([^}]*)\}/.exec(css)?.[1] ?? "";
  if (!block) issues.push("缺 `.gosslan-scroll` 类（内容页滚动容器没有统一口径）");
  else {
    // 2026-11-20：滚动条改成 true overlay（不占布局宽度）⇒ gutter 口径退役。
    // 内容缩进必须**原样保留**（16px = track + gap），否则迁移会让整页内容横移 8px、
    // 标题与内容错开同一条竖线（用户 2026-11-20：「缩进不舒服」）。
    if (!/padding-inline:\s*var\(--gosslan-scroll-inset\)/.test(block))
      issues.push("`.gosslan-scroll` 缺 `padding-inline: var(--gosslan-scroll-inset)`（内容会贴边 / 与标题错开）");
    if (/scrollbar-gutter/.test(block))
      issues.push("`.gosslan-scroll` 不许再写 `scrollbar-gutter`（overlay 滚动条不占位，留 gutter 内容会窄 8px）");
  }
  const track = Number(css.match(/--gosslan-scroll-track:\s*(\d+)px/)?.[1]);
  if (!track) issues.push("缺 `--gosslan-scroll-track`（原生兜底滚动条宽度没有唯一来源）");
  const barRaw = /::-webkit-scrollbar\s*\{\s*width:\s*([^;]+);/.exec(css)?.[1].trim();
  const barIsToken = !!barRaw && barRaw.includes("--gosslan-scroll-track");
  const bar = Number(barRaw?.match(/(\d+)px/)?.[1]);
  if (!barRaw) issues.push("找不到 `::-webkit-scrollbar { width }`（锚点失效，判据会空转）");
  else if (!barIsToken && track && bar !== track)
    issues.push(`滚动条带 ${track}px 与 ::-webkit-scrollbar 宽度 ${bar}px 不一致`);
  const gap = css.match(/--gosslan-scroll-gap:\s*([^;]+);/)?.[1].trim() ?? "";
  if (!gap) issues.push("缺 `--gosslan-scroll-gap`（内容与滚动条带之间没有固定空隙）");
  else if (!gap.includes("--gosslan-gutter"))
    issues.push("`--gosslan-scroll-gap` 必须复用密度刻度的 `--gosslan-gutter`（不许新造数值）");
  const gutter = Number(css.match(/--gosslan-gutter:\s*(\d+)px/)?.[1]);
  if (track && gutter && track + gutter !== 16)
    issues.push(`track(${track}) + gutter(${gutter}) = ${track + gutter} ≠ 16（滚动条带 + 空隙的固定缩进）`);
  if (!/--gosslan-scroll-inset:\s*calc\(var\(--gosslan-scroll-track\)\s*\+\s*var\(--gosslan-scroll-gap\)\)/.test(css))
    issues.push("缺 `--gosslan-scroll-inset`（标题/页脚与内容没有同一条竖线）");
  // 滚动条的粗细分档（用户 2026-11-20：「滚动把手宽度可以按照业务不同粗细不同」）。
  // 三档是这件事的唯一口径：thin 8 / normal 10 / thick 12。
  // ⚠️ 2026-11-26 第四版：条改由 naive-ui 的 Scrollbar 自绘，档位变量是
  //    `--n-scrollbar-width`（覆盖 naive 内联的主题宽度，视觉宽度才分档）；
  //    判据守的是"三档存在且宽度是 8/10/12"，不守实现细节。
  for (const [cls, want] of [["thin", 8], ["normal", 10], ["thick", 12]] as const) {
    const m = new RegExp(`\\.gosslan-os--${cls} \\{([^}]*)\\}`).exec(css);
    if (!m) {
      issues.push(`缺 .gosslan-os--${cls} 档（滚动条的粗细分档）`);
      continue;
    }
    const size = Number(/--n-scrollbar-width:\s*(\d+)px/.exec(m[1])?.[1]);
    if (size !== want) issues.push(`.gosslan-os--${cls} 的 --n-scrollbar-width 应为 ${want}px（实为 ${size}）`);
  }
  return issues;
}

test("SC-02 真实树：滚动条带 + 空隙 + scroll-inset 三者对账", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(findScrollGapIssues(css), [], findScrollGapIssues(css).join("\n"));
});

test("SC-02 真实树：内容页滚动容器必须消费 .gosslan-scroll", () => {
  const pages = [
    "../components/BaseModal.vue",
    "../components/SettingsWindow.vue",
    "../components/SettingsPanel.vue",
    "../components/LogViewer.vue",
    "../components/GroupTasksBoard.vue",
    "../components/search/ChatSearchDialog.vue",
    "../components/FavoritePanel.vue",
    "../components/message/ForwardModal.vue",
    "../components/GroupFilesPanel.vue",
    "../components/AddFriendModal.vue",
    "../components/RemindAudienceDialog.vue",
    "../components/FriendProfile.vue",
    "../layouts/ResponsiveLayout.vue",
  ];
  for (const rel of pages) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8");
    assert.ok(src.includes("gosslan-scroll"), `${rel} 的滚动容器必须消费 .gosslan-scroll（空隙唯一来源）`);
  }
});

test("SC-02 反例自证：删掉缩进 / 加回 gutter / 改档位宽度 都必须红", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const mut = (from: string | RegExp, to: string) => {
    const out = css.replace(from, to);
    assert.notEqual(out, css, `反例自证：${from} 没被替换到，锚点已漂`);
    return out;
  };
  assert.ok(
    findScrollGapIssues(mut(/padding-inline:\s*var\(--gosslan-scroll-inset\);/, "padding-inline: 0px;")).length > 0,
    "把内容缩进删掉必须命中（迁移后内容会贴边 / 与标题错开）",
  );
  assert.ok(
    findScrollGapIssues(mut("--gosslan-scroll-track: 8px;", "--gosslan-scroll-track: 10px;")).length > 0,
    "滚动条带宽度与 ::-webkit-scrollbar 不一致必须命中",
  );
  assert.ok(
    findScrollGapIssues(mut(/(\.gosslan-scroll\s*\{\s*)overscroll-behavior:\s*contain;/, "$1scrollbar-gutter: stable both-edges;\n  overscroll-behavior: contain;")).length > 0,
    "把 gutter 加回内容页必须命中（overlay 滚动条不占位）",
  );
  assert.ok(
    findScrollGapIssues(mut(/--gosslan-scroll-gap:\s*var\(--gosslan-gutter\);/, "--gosslan-scroll-gap: 5px;")).length > 0,
    "空隙新造数值（且破坏对账）必须命中",
  );
  assert.ok(
    findScrollGapIssues(mut(/--gosslan-scroll-inset:\s*calc\(var\(--gosslan-scroll-track\)\s*\+\s*var\(--gosslan-scroll-gap\)\);/, "--gosslan-scroll-inset: 0px;")).length > 0,
    "删掉 scroll-inset（标题与内容对齐）必须命中",
  );
  assert.ok(
    findScrollGapIssues(mut(/(\.gosslan-os--thick \{[^}]*?)--n-scrollbar-width:\s*12px/, "$1--os-size: 9px;")).length > 0,
    "滑块粗细分档被改掉必须命中（粗细是分档口径，不许随手改）",
  );
});

// ---------------- LH-01 左列列表内容竖线（2026-11-08） ----------------
//
// 用户实测（两张截图）：外部链接面板、收藏面板「列表 hover、上面按钮的间距和对齐」不舒服。
// 量出来的根因不是 hover 底色本身，而是**同一列里有三条不同竖线**：
//   头部 `px-3`(12) ｜ 工具栏 `px-2`(8) ｜ 列表行 = 左侧空带 + padding（16~24，随平台滚动条宽度变）
// `scrollbar-gutter: stable both-edges` 的左侧空带宽度**等于平台滚动条宽度**
// （WKWebView 还会按"是否真的溢出"开关它，见 SC-03 注释），头部用固定 px 永远对不上。
// 修法：左列列表走 `.gosslan-list-scroll`（只预留滚动条那一侧），头部/工具栏/行统一 `px-3`
// ⇒ 竖线恒为 12px，与滚动条宽度和平台都无关；行 hover 面因容器无 padding 而通宽。

/** 左列列表的「竖线不一致」问题；空数组 = 合规。 */
function findListLineIssues(src: string, isFavorite: boolean): string[] {
  const issues: string[] = [];
  if (!src.includes("gosslan-list-scroll"))
    issues.push("左列滚动容器没有消费 .gosslan-list-scroll（both-edges 会带回左侧空带）");
  if (!isFavorite && /\bgosslan-scroll\b/.test(src))
    issues.push("仍在用 .gosslan-scroll（左侧空带随平台滚动条宽度变，头部对不上）");
  // 桌面左列**只许一层滚动条**：框架内容区若仍 `overflow-y-auto`，它自带 both-edges，
  // 左侧空带会把内层列表整体推开半个滚动条宽（探针实测 8px），而头部不在那一层里。
  if (!isFavorite && !/<MobilePageFrame[\s\S]{0,240}:scroll="false"/.test(src))
    issues.push("MobilePageFrame 仍自己滚动（`:scroll=\"false\"` 缺失）⇒ 列表被它自身的左侧 gutter 推离头部竖线");
  // 行 / 头部 / 工具栏必须同为 px-3（12px）：任一处回到 px-2 或改成 px-4 都必须红。
  const anchors = isFavorite
    ? [
        "flex shrink-0 flex-col gap-2 px-3 pt-2",
        "flex w-full min-w-0 items-start gap-2.5 overflow-hidden px-3 py-2.5 text-left transition",
      ]
    : [
        "gap-1 border-b border-[var(--gosslan-divider)] px-3 py-1.5",
        "gap-1.5 border-b border-[var(--gosslan-divider)] px-3 py-1",
        "flex items-center gap-0.5 px-3 py-1.5 transition hover:bg-[var(--gosslan-list-hover)]",
      ];
  for (const a of anchors)
    if (!src.includes(a)) issues.push(`没找到「${a.slice(0, 48)}…」⇒ 这一处的内容竖线不在 12px 上`);
  return issues;
}

test("LH-01 真实树：外部链接 / 收藏左列的内容竖线全部落在 px-3", () => {
  const links = readFileSync(new URL("../components/LinksList.vue", import.meta.url), "utf8");
  const fav = readFileSync(new URL("../components/FavoritePanel.vue", import.meta.url), "utf8");
  assert.deepEqual(findListLineIssues(links, false), [], findListLineIssues(links, false).join("\n"));
  assert.deepEqual(findListLineIssues(fav, true), [], findListLineIssues(fav, true).join("\n"));
});

test("LH-01 反例自证：换回 .gosslan-scroll / 行改回 px-2 必须红", () => {
  const links = readFileSync(new URL("../components/LinksList.vue", import.meta.url), "utf8");
  const back = links.replace("gosslan-list-scroll", "gosslan-scroll");
  assert.notEqual(back, links, "反例自证：锚点已漂");
  assert.ok(findListLineIssues(back, false).length > 0, "换回 .gosslan-scroll 必须命中");
  const narrow = links.replace(
    "flex items-center gap-0.5 px-3 py-1.5 transition",
    "flex items-center gap-0.5 px-2 py-1.5 transition",
  );
  assert.notEqual(narrow, links, "反例自证：行锚点已漂");
  assert.ok(findListLineIssues(narrow, false).length > 0, "行内容缩进改回 8px 必须命中");
  const twoScroll = links.replaceAll(':scroll="false"', "");
  assert.notEqual(twoScroll, links, "反例自证：`:scroll=\"false\"` 锚点已漂");
  assert.ok(findListLineIssues(twoScroll, false).length > 0, "框架重新自己滚动（两层滚动条）必须命中");
});

// ---------------- SP-01 分栏把手不抢滚动条（2026-11-08） ----------------
//
// 用户实测：左列与会话区之间的拖拽把手把左列滚动条盖住，点滚动条只会触发左右拖拽。
// 根因：把手 `w-2` + `-mx-1` 向两侧各探 4px ⇒ 覆盖滚动条带最右 4px（实测重叠 4px）。
// 修法：命中区整条落在 main 一侧（`-mr-2` 抵消布局宽度，净占位 0；收藏页那条 `left` 不再 `- 4`）。
// 判据只看"负外边距的朝向"与"收藏页 left 的偏移"，不认 z-index（那是硬压，不是切开命中区）。

function findSplitterIssues(src: string): string[] {
  const issues: string[] = [];
  const handles = [...src.matchAll(/class="[^"]*\bw-2\b[^"]*cursor-col-resize[^"]*"/g)].map((m) => m[0]);
  if (handles.length < 2) issues.push(`只找到 ${handles.length} 条分栏把手（应为 2：会话列表 / 收藏页）`);
  for (const h of handles) {
    if (/(?:^|\s)-mx-/.test(h) || /(?:^|\s)-ml-/.test(h))
      issues.push(`把手向列表一侧探出（${h.slice(0, 40)}…）⇒ 会盖住滚动条带`);
  }
  // 静态 class 之外的 `:class` 绑定也要看：从每条把手往后 240 字（覆盖同一标签的 :class 行）。
  for (const m of src.matchAll(/cursor-col-resize/g)) {
    const block = src.slice(m.index ?? 0, (m.index ?? 0) + 240);
    if (/(?:^|[\s"'])-mx-/.test(block) || /(?:^|[\s"'])-ml-/.test(block))
      issues.push("把手的 :class 绑定里有向左探出的负外边距（会盖住滚动条带）");
  }
  if (!/-mr-2/.test(src)) issues.push("把手缺 `-mr-2`（命中区没有整体落在 main 一侧）");
  if (/RAIL_W \+ listW - 4/.test(src)) issues.push("收藏页把手仍向列表一侧多探 4px（left 还在 `- 4`）");
  return issues;
}

test("SP-01 真实树：分栏把手命中区整体落在 main 一侧", () => {
  const src = readFileSync(new URL("../layouts/ResponsiveLayout.vue", import.meta.url), "utf8");
  assert.deepEqual(findSplitterIssues(src), [], findSplitterIssues(src).join("\n"));
});

test("SP-01 反例自证：把手改回 -mx-1 / 收藏页 left 改回 -4 必须红", () => {
  const src = readFileSync(new URL("../layouts/ResponsiveLayout.vue", import.meta.url), "utf8");
  const oldMargin = src.replaceAll("-mr-2", "-mx-1");
  assert.notEqual(oldMargin, src, "反例自证：-mr-2 锚点已漂");
  assert.ok(findSplitterIssues(oldMargin).length > 0, "改回 -mx-1（覆盖滚动条）必须命中");
  const oldLeft = src.replace("`${RAIL_W + listW}px`", "`${RAIL_W + listW - 4}px`");
  assert.notEqual(oldLeft, src, "反例自证：收藏页 left 锚点已漂");
  assert.ok(findSplitterIssues(oldLeft).length > 0, "收藏页 left 改回 -4 必须命中");
});

/** SP-02：分栏把手按 Apple HIG 统一 —— 层级高于聊天输入区、命中区扩到 main 侧、键盘/双击可达。 */
function findSplitterUxIssues(layout: string, chat: string): string[] {
  const bad: string[] = [];
  const seps = (layout.match(/role="separator"/g) ?? []).length;
  if (seps < 2) bad.push(`分栏把手只有 ${seps} 条带 role=separator（应为 2：会话列表 / 收藏页）`);
  if ((layout.match(/aria-valuenow="listW"/g) ?? []).length < 2) bad.push("分栏把手缺 aria-valuenow 实时读数");
  if ((layout.match(/@keydown="onResizeKeydown"/g) ?? []).length < 2) bad.push("分栏把手缺方向键键盘微调");
  if ((layout.match(/@dblclick="resetListWidth"/g) ?? []).length < 2) bad.push("分栏把手缺双击复位");
  if ((layout.match(/before:-right-2/g) ?? []).length < 2) bad.push("分栏把手命中区未向 main 侧扩 8px");
  if ((layout.match(/\bz-30\b/g) ?? []).length < 2) bad.push("分栏把手层级不是 z-30（会被聊天输入层 z-20 盖住）");
  if (!/\bz-20\b/.test(chat)) bad.push("聊天输入层 composerShell 的 z-20 锚点不在了（层级对账失去分母）");
  return bad;
}

test("SP-02：分栏把手按 Apple 标准统一（层级压在输入层之上、命中区够大、键盘/双击可达）", () => {
  const layout = readFileSync(new URL("../layouts/ResponsiveLayout.vue", import.meta.url), "utf8");
  const chat = readFileSync(new URL("../components/ChatWindow.vue", import.meta.url), "utf8");
  assert.deepEqual(findSplitterUxIssues(layout, chat), [], findSplitterUxIssues(layout, chat).join("\n"));
  // 反例自证：把层级降回 z-10 必须被同一条判据抓到。
  const low = layout.replaceAll("z-30", "z-10");
  assert.notEqual(low, layout, "反例自证：z-30 锚点已漂");
  assert.ok(findSplitterUxIssues(low, chat).length > 0, "降回 z-10 必须命中");
  // 反例自证：摘掉双击复位/键盘微调必须命中。
  const noKeys = layout.replaceAll('@keydown="onResizeKeydown"', "");
  assert.notEqual(noKeys, layout, "反例自证：键盘微调锚点已漂");
  assert.ok(findSplitterUxIssues(noKeys, chat).length > 0, "缺键盘微调必须命中");
});

// ---------------- SC-03 设置窗口「常驻滚动轨道」（2026-11-07 第三次，按像素） ----------------
//
// 用户第三次报同一个症状：「关于」页边距比上面带滚动条的分区小。
// 实测（WKWebView，780×600 = 设置窗口默认尺寸）：
//   会滚的分区  card 216..764（clientW 572 / offsetW 580，滚动条 8px）
//   不滚的分区  card 208..772（clientW 580，**gutter 一个像素都没有**）
// 根因：WKWebView 只在**真的出现滚动条**时才兑现 `scrollbar-gutter: stable both-edges`；
// 内容不溢出 ⇒ 两侧预留全部消失 ⇒ 卡片比标题那条竖线（`--gosslan-scroll-inset`）各宽 8px。
// Chromium 会无条件预留 ⇒ 这条差异在 Chromium 上永远看不出来（所以前几轮"声明存在"的判据全绿）。
//
// 修法（不许在分区里补 padding）：让共享容器的滚动条**常驻**（`overflow-y-scroll`），
// 两类分区走同一档几何。判据：共享容器必须 `overflow-y-scroll`，且不许回 `auto`。

/** 取设置窗口里挂 `.gosslan-scroll` 的那个**统一滚动容器**的 class 串。 */
function settingsScrollClass(src: string): string {
  return /<OverlayScroll\s+class="([^"]*\bgosslan-scroll\b[^"]*)"/.exec(src)?.[1] ?? "";
}

/**
 * 设置窗口的滚动区口径（2026-11-20 迁移后）。
 *
 * 旧口径是"原生容器 + `overflow-y-scroll` 常驻轨道"—— 常驻是为了让 WKWebView 在
 * 不滚的分区也兑现两侧 gutter（否则「关于页边距变小」）。
 * 现在滚动条是 **true overlay**（不占布局宽度、不需要 gutter），常驻反而会让轨道一直挂着 ⇒ 退役。
 */
function findSettingsTrackIssues(src: string): string[] {
  const cls = settingsScrollClass(src);
  if (!cls) return ["SettingsWindow.vue 里找不到挂 `.gosslan-scroll` 的统一滚动容器"];
  const issues: string[] = [];
  if (/overflow-y-/.test(cls))
    issues.push("统一滚动容器自己管滚动，不许再写 overflow-y-*（会双份滚动条）");
  if (/\bscrollbar-gutter\b/.test(cls))
    issues.push("统一滚动容器不许再挂 scrollbar-gutter（overlay 不占位）");
  return issues;
}

test("SC-03 真实树：设置窗口的滚动区走统一容器（不靠 gutter 撑宽度）", () => {
  const src = readFileSync(new URL("../components/SettingsWindow.vue", import.meta.url), "utf8");
  assert.deepEqual(findSettingsTrackIssues(src), [], findSettingsTrackIssues(src).join("\n"));
});

test("SC-03 反例自证：把统一容器改回原生 overflow-y-scroll 必须红", () => {
  const src = readFileSync(new URL("../components/SettingsWindow.vue", import.meta.url), "utf8");
  // 只替换 class 串里的那一处（注释里也可能出现同样的字样，不能让它先被替换掉）。
  const mutated = src.replace(
    /(<OverlayScroll\s+class="[^"]*\bgosslan-scroll\b[^"]*)/,
    "$1 overflow-y-scroll",
  );
  assert.notEqual(mutated, src, "反例自证：class 串里的 `<OverlayScroll class=...gosslan-scroll` 没被替换到，锚点已漂");
  assert.ok(findSettingsTrackIssues(mutated).length > 0, "改回原生滚动必须命中（不许空转）");
});

// ---------------- SC-04 横排容器不许吃纵向滚动条/纵向槽位（2026-11-08） ----------------
//
// 用户实测（截图）：群任务页签条「我的 / 全部 / 我创建 / 已归档」右侧挂着一条竖滚动条。
// 根因**不是** `scrollbar-gutter: stable` 被套上去，而是 CSS 规定
// `overflow-x: auto` 会把另一轴的 `visible` 计算成 `auto` ⇒ 页签下划线写的是
// `-bottom-px`（只越界 1px），于是 `scrollHeight - clientHeight = 1`，真的长出
// 8px 竖滚动条（探针读数 `barW=8 / vOver=1 / overflowY=auto`）。
//
// 定式：**固定高度的横排容器永远不许有纵向滚动条、也不许预留纵向槽位**
// （标签条 / 工具行 / 状态条 / 面包屑一类）。修法是 `style.css` 的全局
// `.overflow-x-auto/.overflow-x-scroll { overflow-y: hidden; scrollbar-gutter: auto }`；
// 这一条盯两件事：① 全局规则不许被改回去；② 模板里不许把纵向滚动族又叠到横排容器上。

/** class 属性按空白切 token（**精确匹配**，不能用 includes：
 *  `px-[var(--gosslan-scroll-inset)]` 含子串 `gosslan-scroll`，includes 会误报）。 */
function classTokens(cls: string): string[] {
  return cls.split(/\s+/).filter(Boolean);
}

const H_STRIP_TOKENS = new Set(["overflow-x-auto", "overflow-x-scroll"]);
/** 要求"纵向滚动/纵向槽位"的族：横排条跟它们叠用就一定要么长出滚动条、要么留槽。 */
const V_TRACK_TOKENS = new Set([
  "overflow-y-auto",
  "overflow-y-scroll",
  "overflow-auto",
  "gosslan-scroll",
  "scrollbar-both",
]);

/** 返回模板里"横排容器同时要求纵向滚动/槽位"的位置（空数组 = 合规）。 */
function findStripVerticalTrackIssues(src: string): { line: number; message: string }[] {
  const issues: { line: number; message: string }[] = [];
  for (const m of src.matchAll(/class="([^"]*)"/g)) {
    const tokens = classTokens(m[1]);
    if (!tokens.some((tk) => H_STRIP_TOKENS.has(tk))) continue;
    const hits = tokens.filter((tk) => V_TRACK_TOKENS.has(tk));
    // 任意值语法 `[scrollbar-gutter:stable]` / `[scrollbar-gutter:stable_both-edges]`
    const gutter = tokens.filter((tk) => /^\[scrollbar-gutter:/.test(tk));
    if (hits.length === 0 && gutter.length === 0) continue;
    const line = src.slice(0, m.index ?? 0).split("\n").length;
    issues.push({
      line,
      message:
        `横排容器同时要求纵向滚动/槽位（${[...hits, ...gutter].join(" ")}）`
        + " ⇒ 固定高度横排条会长出竖滚动条或预留竖槽位",
    });
  }
  return issues;
}

/** `style.css` 里"横排只许横向滚"的全局规则是否齐备。 */
function horizontalStripRuleIssues(css: string): string[] {
  const issues: string[] = [];
  const block = /\.overflow-x-auto\s*,\s*\.overflow-x-scroll\s*\{([^}]*)\}/.exec(css)?.[1];
  if (!block) {
    issues.push(
      "style.css 缺 `.overflow-x-auto, .overflow-x-scroll { … }` 全局规则"
      + "（横排容器就没有统一口径，`overflow-x: auto` 会把纵向算成 auto）",
    );
    return issues;
  }
  if (!/overflow-y:\s*hidden/.test(block))
    issues.push("全局横排滚动规则缺 `overflow-y: hidden`（纵向会被算成 auto，长出竖滚动条）");
  if (!/scrollbar-gutter:\s*auto/.test(block))
    issues.push("全局横排滚动规则缺 `scrollbar-gutter: auto`（不许给横排条预留纵向槽位）");
  return issues;
}

test("SC-04 真实树：全部 .vue 里没有「横排 + 纵向滚动/槽位」的叠用", () => {
  const srcDir = join(import.meta.dirname, "..");
  const files = collectVueFiles(srcDir);
  assert.ok(files.length > 20, `应扫描到全部组件，实际 ${files.length} 个`);
  const bad: string[] = [];
  let strips = 0;
  for (const f of files) {
    const src = readFileSync(f, "utf8");
    strips += (src.match(/\boverflow-x-(?:auto|scroll)\b/g) ?? []).length;
    for (const issue of findStripVerticalTrackIssues(src)) {
      bad.push(`${f.slice(srcDir.length + 1).replaceAll("\\", "/")}:${issue.line}  ${issue.message}`);
    }
  }
  // 判据不能空转：真有横排滚动容器被扫到（当前 4 处：附件条 / 灯箱缩略图 / 群任务页签 / 收藏工具行）。
  assert.ok(strips >= 4, `应扫到 ≥4 处横排滚动容器，实际 ${strips} 处（判据可能在空转）`);
  assert.deepEqual(bad, [], `以下横排容器要求了纵向滚动/槽位：\n${bad.join("\n")}`);
});

test("SC-04 真实树：style.css 的横排滚动全局规则齐备", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(horizontalStripRuleIssues(css), [], horizontalStripRuleIssues(css).join("\n"));
});

test("SC-04 反例自证：横排叠 gosslan-scroll / 纵向 scroll 都必须命中", () => {
  const withStrip = `<div class="flex shrink-0 items-center gap-1 overflow-x-auto border-b">`;
  assert.deepEqual(findStripVerticalTrackIssues(withStrip), [], "纯横排不该报");
  const withVertical = `<div class="flex overflow-x-auto gosslan-scroll">`;
  assert.equal(findStripVerticalTrackIssues(withVertical).length, 1, "横排叠 .gosslan-scroll 必须报");
  const withYScroll = `<div class="flex overflow-x-auto overflow-y-scroll">`;
  assert.equal(findStripVerticalTrackIssues(withYScroll).length, 1, "横排叠 overflow-y-scroll 必须报");
  const withGutter = `<div class="flex overflow-x-auto [scrollbar-gutter:stable]">`;
  assert.equal(findStripVerticalTrackIssues(withGutter).length, 1, "横排叠 scrollbar-gutter 必须报");
  // 反例的**反例**：任意值语法里出现 gosslan-scroll 子串不许误报（真实代码里就有）。
  const substring = `<div class="flex overflow-x-auto px-[var(--gosslan-scroll-inset)]">`;
  assert.deepEqual(findStripVerticalTrackIssues(substring), [], "子串 `gosslan-scroll` 不许误报");
});

test("SC-04 反例自证：把 `overflow-y: hidden` 改回 auto 必须红（全局规则不许空转）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const broken = css.replace(
    /(\.overflow-x-auto\s*,\s*\.overflow-x-scroll\s*\{[^}]*overflow-y:\s*)hidden/,
    "$1auto",
  );
  assert.notEqual(broken, css, "反例自证：`overflow-y: hidden` 没被替换到，锚点已漂");
  assert.ok(horizontalStripRuleIssues(broken).length > 0, "改回 auto 必须命中（不许空转）");
  const noGutter = css.replace(
    /(\.overflow-x-auto\s*,\s*\.overflow-x-scroll\s*\{[^}]*scrollbar-gutter:\s*)auto/,
    "$1stable",
  );
  assert.notEqual(noGutter, css, "反例自证：`scrollbar-gutter: auto` 没被替换到，锚点已漂");
  assert.ok(horizontalStripRuleIssues(noGutter).length > 0, "把横排槽位改回 stable 必须命中");
});

// ---------------- TH 图片缩略图：等比完整呈现，不切割 ----------------
// 用户 2026-11-07：「所有图片绝对不要切割」。大图（灯箱/气泡/收藏/转发/合并卡）早已是
// `object-contain`（CE-01 钉住），漏的是**缩略图**这一类：方框固定、内容被 `object-cover`
// 裁掉长图/宽图的边。头像不在本条管辖内 —— 头像是「按框裁」的身份标识，不是图片内容。
const THUMB_FILES = [
  "../components/TodoImageThumb.vue",
  "../components/chat/MessageComposer.vue",
] as const;

/** 返回缩略图里所有仍在裁切的 `<img>`（`object-cover` ⇒ 命中）。 */
function findThumbCropIssues(src: string): string[] {
  const issues: string[] = [];
  for (const m of src.matchAll(/<img\b[^>]*>/gs)) {
    const tag = m[0].replace(/\s+/g, " ");
    if (/\bobject-cover\b/.test(tag)) {
      issues.push(`缩略图 <img> 用了 object-cover（会裁掉图片边缘）：${tag.slice(0, 140)}`);
    }
  }
  return issues;
}

test("TH-01 真实树：缩略图全部 object-contain（不切割）", () => {
  for (const rel of THUMB_FILES) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8");
    assert.deepEqual(findThumbCropIssues(src), [], `${rel}\n${findThumbCropIssues(src).join("\n")}`);
  }
});

test("TH-01 反例自证：缩略图改回 object-cover 必须红", () => {
  for (const rel of THUMB_FILES) {
    const src = readFileSync(new URL(rel, import.meta.url), "utf8");
    // 只替换 `<img … class="…">` 里那一处（注释里也有 `object-contain` 字样，先命中注释就等于空转）。
    const mutated = src.replace(/(<img\b[^>]*class="[^"]*)\bobject-contain\b/, "$1object-cover");
    assert.notEqual(mutated, src, `${rel}：锚点已漂，脚本里找不到 object-contain`);
    assert.ok(findThumbCropIssues(mutated).length > 0, `${rel}：改回 cover 必须命中（不许空转）`);
  }
});

// ---------------- DE 密度刻度（2026-11-07 第三轮） ----------------

/** 密度五档必须成对、且命中区域不能低于下限（VS Code compact 只收紧内距，不牺牲可点性）。 */
function findDensityIssues(css: string): string[] {
  const out: string[] = [];
  const grab = (name: string) =>
    Number(css.match(new RegExp(`--gosslan-${name}:\\s*(\\d+)px`))?.[1]);
  const cardPad = grab("card-pad");
  const inset = grab("card-pad-inset");
  const sectionGap = grab("section-gap");
  const rowMin = grab("row-min-h");
  const gutter = grab("gutter");
  for (const [name, v] of [["card-pad", cardPad], ["card-pad-inset", inset],
    ["section-gap", sectionGap], ["row-min-h", rowMin], ["gutter", gutter]] as const) {
    if (!v) out.push(`缺 \`--gosslan-${name}\``);
  }
  if (cardPad && inset && inset > cardPad) out.push("内嵌块内距不得大于卡片行内距");
  if (rowMin && rowMin < 40) out.push(`row-min-h ${rowMin} < 40（内容页可点行低于下限）`);
  return out;
}

test("DE-01 真实树：密度刻度成对、可点行不低于 40", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(findDensityIssues(css), [], findDensityIssues(css).join("\n"));
});

test("DE-01 反例自证：行高压到 32 / 内嵌块大于卡片行 都必须红", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const mut = (from: string, to: string) => {
    const out = css.replace(from, to);
    assert.notEqual(out, css, `反例自证：${from} 没被替换到，锚点已漂`);
    return out;
  };
  assert.ok(
    findDensityIssues(mut("--gosslan-row-min-h: 40px;", "--gosslan-row-min-h: 32px;")).length > 0,
    "可点行压到 32px 必须命中",
  );
  assert.ok(
    findDensityIssues(mut("--gosslan-card-pad-inset: 8px;", "--gosslan-card-pad-inset: 14px;")).length > 0,
    "内嵌块内距大于卡片行必须命中",
  );
});

test("SC-01 真实树：消息里的焦点环必须内缩（外扩环会被列表/卡片裁掉一边）", () => {
  const files = scrollSurfaceFiles();
  const bad = files.flatMap((f) => findOutsetFocusRings(f.src).map((ln) => `${f.name}:${ln}`));
  assert.deepEqual(bad, [], `焦点环缺 focus-visible:ring-inset（会被 overflow 裁切）：\n${bad.join("\n")}`);
});

test("SC-01 反例自证：加回 gutter / 复活 .scrollbar-both / 加回补偿 hack 都必须红", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const mut = (from: string | RegExp, to: string) => {
    const out = css.replace(from, to);
    assert.notEqual(out, css, `反例自证：${from} 没被替换到，锚点已漂`);
    return out;
  };
  // 2026-11-20：gutter 口径退役 ⇒ 反例方向也反过来：**加回** gutter 必须命中。
  assert.ok(
    findScrollGutterIssues(mut(/(\.overflow-y-scroll\s*\{[\s\S]{0,200}?)overscroll-behavior:\s*contain;/, "$1scrollbar-gutter: stable;\n  overscroll-behavior: contain;")).length > 0,
    "加回 scrollbar-gutter 必须命中（overlay 滚动条不占布局宽度）",
  );
  assert.ok(
    findScrollGutterIssues(mut(/(\.gosslan-scroll\s*\{)/, "$1scrollbar-gutter: stable both-edges;")).length > 0,
    "内容页加回 gutter 必须命中",
  );
  assert.ok(
    findScrollGutterIssues(mut(/(\.gosslan-scroll\s*\{)/, ".scrollbar-both { scrollbar-gutter: stable both-edges; }\n$1")).length > 0,
    "复活 .scrollbar-both 必须命中",
  );
  const hack = `<div class="overflow-y-auto pr-[var(--gosslan-scroll-gutter)] -mr-[var(--gosslan-scroll-gutter)]"></div>`;
  assert.ok(findScrollHacks(hack).length >= 1, "补偿 hack 必须命中");
  const overlay = `<div style="scrollbar-width: thin" class="overflow-y-auto"></div>`;
  assert.ok(findScrollHacks(overlay).length >= 1, "scrollbar-width 覆盖必须命中");
  assert.ok(findScrollHacks(`<div class="overflow-y-auto p-4"></div>`).length === 0, "正常容器不许误伤");
});

test("SC-01 反例自证：把 focus-visible:ring-inset 删掉必须命中（不许空转）", () => {
  const good = `<button class="focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-primary"></button>`;
  const badRing = `<button class="focus-visible:ring-2 focus-visible:ring-primary"></button>`;
  assert.deepEqual(findOutsetFocusRings(good), []);
  assert.equal(findOutsetFocusRings(badRing).length, 1, "外扩焦点环必须命中");
  assert.deepEqual(findOutsetFocusRings(`<button class="focus-visible:ring-offset-2"></button>`), [],
    "只写 ring-offset 不是外扩环，不许误伤");
});

// ---------------- PC-01 浮层限高只走一处口径（2026-11-07） ----------------

/**
 * 用户报「群任务的标签下拉，标签一多就顶出窗口，最下面的项点不到」。
 *
 * 统一规则：最大高度 = 触发器到**窗口可视边缘**的可用空间（Reka 的
 * `--reka-popper-available-height`，已扣 `collisionPadding`），放不下就内部滚动。
 * 这条判据守两件事：
 * 1. `style.css` 那处共享类必须真的写着限高 + 内部滚动 + 稳定滚动条槽；
 * 2. 任何组件都不许在 `.gosslan-menu` 的 class 里再写死 `max-h-*`（第二套口径）。
 */

const POP_EDGE_RE = /--gosslan-pop-edge:\s*(\d+)px/;
const POP_CLAMP_SELECTOR = ".gosslan-menu,\n.gosslan-pop-clamp {";

/** 从一份 CSS 里切出共享限高块；切不到就返回空串（调用方必须把它当成锚点失效）。 */
function popClampBlock(css: string): string {
  const at = css.indexOf(POP_CLAMP_SELECTOR);
  if (at < 0) return "";
  return css.slice(at, css.indexOf("}", at));
}

/** 共享限高块缺项 → 逐条报出；全齐 → 空数组。 */
function findPopClampIssues(css: string): string[] {
  const block = popClampBlock(css);
  if (!block) return ["找不到 `.gosslan-menu, .gosslan-pop-clamp` 共享限高块（浮层没有统一口径）"];
  const issues: string[] = [];
  if (!/max-height:\s*var\(--reka-popper-available-height,\s*calc\(100dvh/.test(block))
    issues.push("共享限高块没有吃 `--reka-popper-available-height` 或兜底不是 `100dvh`（移动端 `100vh` 含地址栏，弹层会顶出窗口）");
  if (!/max-width:\s*var\(--reka-popper-available-width/.test(block))
    issues.push("共享限高块没有吃 `--reka-popper-available-width`（弹层会横向溢出）");
  if (!/overflow-y:\s*auto/.test(block)) issues.push("共享限高块没有 `overflow-y: auto`（超出部分被裁）");
  // 2026-11-20：`scrollbar-gutter` 口径退役（统一滚动容器是 overlay，不占布局宽度）。
  // 浮层这块**暂不迁**统一容器（Reka popper 的定位依赖内容盒原样）⇒ 至少不许再预留 8px 槽位，
  // 否则浮层内容会比别处窄一截、左右不对称。
  if (/scrollbar-gutter/.test(stripComments(block)))
    issues.push("共享限高块不许再有 `scrollbar-gutter`（gutter 口径已退役：内容会被压窄 8px）");
  if (!/overscroll-behavior:\s*contain/.test(block))
    issues.push("共享限高块没有 `overscroll-behavior: contain`（滚到底会带动页面");
  const edge = css.match(POP_EDGE_RE);
  if (!edge || Number(edge[1]) < 8)
    issues.push("`--gosslan-pop-edge` 必须 ≥ 8px（浮层贴边至少留一个安全边距）");
  return issues;
}

/** 扫描一份 .vue：class 里同时出现 `gosslan-menu` 这个 token 与 `max-h-*` ⇒ 第二套口径。 */
function findMenuHardMaxHeight(src: string): Array<{ line: number; cls: string }> {
  const stripped = src.replace(/<!--[\s\S]*?-->/g, (m) => m.replace(/[^\n]/g, " "));
  const out: Array<{ line: number; cls: string }> = [];
  for (const m of stripped.matchAll(/class="([^"]*)"/g)) {
    const tokens = m[1].split(/[\s]+/);
    if (!tokens.includes("gosslan-menu")) continue;
    const hard = tokens.find((t) => /^max-h-/.test(t));
    if (!hard) continue;
    out.push({ line: stripped.slice(0, m.index ?? 0).split("\n").length, cls: m[1] });
  }
  return out;
}

function allVueSources(): Array<{ name: string; src: string }> {
  const root = new URL("../", import.meta.url);
  const out: Array<{ name: string; src: string }> = [];
  const walk = (dir: URL) => {
    for (const ent of readdirSync(dir, { withFileTypes: true })) {
      const url = new URL(ent.name, dir);
      if (ent.isDirectory()) {
        if (ent.name === "node_modules" || ent.name.startsWith(".")) continue;
        walk(new URL(`${ent.name}/`, dir));
      } else if (ent.name.endsWith(".vue")) {
        out.push({ name: url.pathname, src: readFileSync(url, "utf8") });
      }
    }
  };
  walk(root);
  return out;
}

test("PC-01 真实树：共享限高块齐备，2026-11-07 无一处 `.gosslan-menu` 再写死 max-h（分母现数）", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  assert.deepEqual(findPopClampIssues(css), [], findPopClampIssues(css).join("\n"));

  const files = allVueSources();
  assert.ok(files.length >= 60, `只扫到 ${files.length} 份 .vue —— 判据可能扫错目录`);
  const offenders = files.flatMap((f) =>
    findMenuHardMaxHeight(f.src).map((i) => `${f.name}:${i.line} ${i.cls}`),
  );
  assert.deepEqual(offenders, [], `浮层又写死了 max-height（应走共享限高块）：\n${offenders.join("\n")}`);
  console.log(`· PC-01 分母：扫 ${files.length} 份 .vue，硬写 max-h 的 .gosslan-menu 0 处`);
});

test("PC-01 真实树：不走 `.gosslan-menu` 的自绘浮层也挂共享限高", () => {
  const emoji = readFileSync(new URL("../components/EmojiPicker.vue", import.meta.url), "utf8");
  assert.match(emoji, /data-emoji-panel[\s\S]*?class="gosslan-pop-clamp/, "表情面板必须挂 `.gosslan-pop-clamp`");
  const receipt = readFileSync(new URL("../components/message/MessageReceipt.vue", import.meta.url), "utf8");
  assert.match(receipt, /data-readers-popover[\s\S]*?class="gosslan-pop-clamp/, "已读名单必须挂 `.gosslan-pop-clamp`");
  const search = readFileSync(new URL("../components/search/ChatSearchDialog.vue", import.meta.url), "utf8");
  assert.doesNotMatch(search, /gosslan-menu[^"]*max-h-/, "搜索筛选下拉不许再写死 max-h-64");
});

test("PC-01 边距只有一个来源：全站 collision-padding 都吃 POPOVER_EDGE（字面量 8 必须红）", () => {
  const bounds = readFileSync(new URL("./popoverBounds.ts", import.meta.url), "utf8");
  assert.match(bounds, /export const POPOVER_EDGE = 8;/, "POPOVER_EDGE 必须固定为 8px");

  // 2026-11-07：分母从「两个关键组件」扩到**全站 .vue**。之前只盯 2 个文件，
  // 实际还有 13 处硬编码 `8` 没人管（复审 R6）。扫描面必须覆盖全部组件。
  const users = allVueSources().filter((f) => f.src.includes("collision-padding"));
  const occurrences = users.reduce(
    (n, f) => n + (f.src.match(/collision-padding/g)?.length ?? 0),
    0,
  );
  assert.ok(
    occurrences >= 15,
    `只扫到 ${users.length} 个文件 / ${occurrences} 处 collision-padding，扫描面可能漏了`,
  );
  const isOffender = (src: string) =>
    !src.includes('from "@/utils/popoverBounds"') ||
    !src.includes(':collision-padding="POPOVER_EDGE"');
  const offenders = users.filter((f) => isOffender(f.src));
  assert.deepEqual(
    offenders.map((f) => f.name),
    [],
    "这些组件的 collisionPadding 没有统一吃 POPOVER_EDGE",
  );
  // 反例自证：同一个判定必须能认出字面量 8，也必须放过正例（否则零 offenders 只是空转）。
  assert.ok(isOffender('<DropdownMenuContent :collision-padding="8" />'), "字面量 8 没被认出");
  assert.ok(
    !isOffender(
      '<script>import { POPOVER_EDGE } from "@/utils/popoverBounds";</script>' +
        '<DropdownMenuContent :collision-padding="POPOVER_EDGE" />',
    ),
    "正例被判成 offenders",
  );
});

test("PC-01 反例自证：删限高 / 删内部滚动 / 边距归零都必须红", () => {
  const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");
  const mut = (from: string | RegExp, to: string) => {
    const out = css.replace(from, to);
    if (out === css) throw new Error(`反例自证：${from} 没被替换到，锚点已漂`);
    return out;
  };
  assert.ok(
    findPopClampIssues(mut(/max-height:\s*var\(--reka-popper-available-height[^;]*;/g, "max-height: none;")).length > 0,
    "删掉限高必须命中",
  );
  assert.ok(
    findPopClampIssues(mut(/overflow-y:\s*auto;/g, "overflow: visible;")).length > 0,
    "删掉内部滚动必须命中",
  );
  assert.ok(
    findPopClampIssues(mut(POP_EDGE_RE, "--gosslan-pop-edge: 0px;")).length > 0,
    "边距归零必须命中",
  );
  // 空转自证：共享块整段消失也必须红。
  assert.ok(
    findPopClampIssues(mut(POP_CLAMP_SELECTOR, ".gosslan-menu {\n")).length > 0,
    "共享块缺失必须命中",
  );
  // M-6：兜底退回 100vh 也必须红（移动端 WebView 的 100vh 含地址栏）。
  assert.ok(
    findPopClampIssues(
      mut(/calc\(100dvh - var\(--gosslan-pop-edge\) \* 2\)/g, "calc(100vh - var(--gosslan-pop-edge) * 2)"),
    ).length > 0,
    "兜底退回 100vh 必须命中",
  );
});

test("M-6：@成员下拉上限收进 popoverBounds.ts，组件里不许再写 max-h-44", () => {
  const srcDir = join(import.meta.dirname, "..");
  const composer = readFileSync(join(srcDir, "components", "chat", "MessageComposer.vue"), "utf8");
  const bounds = readFileSync(join(srcDir, "utils", "popoverBounds.ts"), "utf8");
  const mentionIssues = (src: string) => {
    const out: string[] = [];
    if (/max-h-44/.test(src)) out.push("组件里又写死了 max-h-44（第二套限高口径）");
    if (!/ref="mentionScrollRef"[^>]*:style="[^"]*maxHeight:[^"]*MENTION_POP_MAX_H/.test(src)) {
      out.push("成员列表没有使用 popoverBounds.ts 的 MENTION_POP_MAX_H");
    }
    return out;
  };
  assert.deepEqual(mentionIssues(composer), []);
  assert.match(bounds, /export const MENTION_POP_MAX_H = 176/);
  // 反例自证：把上限写回类名 ⇒ 同一条判据必须报。
  const hardCoded = composer.replace(/(ref="mentionScrollRef"\s+class="surface-float) /, "$1 max-h-44 ");
  assert.notEqual(hardCoded, composer, "锚点没命中：@成员下拉的 class 变了形状");
  assert.ok(mentionIssues(hardCoded).length > 0, "写回 max-h-44 必须报");
});

// ---------------- CE-01 预览图绝对不许被切割（2026-11-07） ----------------

/**
 * 用户报「预览状态图片四角是黑的」。
 *
 * 预览态（灯箱 / 独立预览窗）的图**一个像素都不许丢**：圆角、`overflow-hidden`、
 * `object-fit: cover`、`w-full` 撑框，任何一项都会切掉四角或上下边。
 * 缩略图（气泡 / 待办格子 / 收藏列表）可以按容器裁，但点开后的预览必须是原图。
 */
function findPreviewCropIssues(src: string): string[] {
  const imgTag = src.match(/<motion\.img[\s\S]*?data-lightbox-img[\s\S]*?>/)?.[0];
  if (!imgTag) return ["找不到 `data-lightbox-img` 的 <motion.img> 锚点（预览图契约已漂）"];
  const issues: string[] = [];
  if (!/rounded-none/.test(imgTag)) issues.push("预览图缺 `rounded-none`（四角会被圆角切掉）");
  if (/rounded-\[/.test(imgTag)) issues.push("预览图写了圆角");
  if (/overflow-hidden/.test(imgTag)) issues.push("预览图写了 `overflow-hidden`");
  if (!/object-contain/.test(imgTag)) issues.push("预览图缺 `object-contain`（`cover` 会裁边）");
  if (/object-cover/.test(imgTag)) issues.push("预览图写了 `object-cover`");
  // stage 是 img 唯一的外部框（两者之间没有其它元素），所以直接查它的开标签即可。
  // ⚠️ 不许用 `indexOf("data-lightbox-stage")` 再切区间：注释里也写了这个词，会切错位置。
  const stageTag = src.match(/<div[^>]*data-lightbox-stage[^>]*>/)?.[0] ?? "";
  if (!stageTag) issues.push("缺 `data-lightbox-stage` 锚点（裁剪祖先没处查）");
  if (/overflow-hidden/.test(stageTag)) issues.push("预览图的 stage 出现 `overflow-hidden`");
  if (/rounded-(?!none)/.test(stageTag)) issues.push("预览图的 stage 出现圆角");
  return issues;
}

test("CE-01 真实树：灯箱预览图不圆角、不裁切、必须 object-contain（含 stage 之间无裁剪祖先）", () => {
  const src = readFileSync(new URL("../components/message/ImageLightbox.vue", import.meta.url), "utf8");
  assert.deepEqual(findPreviewCropIssues(src), [], findPreviewCropIssues(src).join("\n"));
  const preview = readFileSync(new URL("../components/window/PreviewWindow.vue", import.meta.url), "utf8");
  assert.match(preview, /<ImageLightbox/, "独立预览窗口必须复用同一个灯箱（否则两套裁剪口径）");
});

test("CE-01 反例自证：补圆角 / 加 overflow-hidden / 改 object-cover 都必须红", () => {
  const src = readFileSync(new URL("../components/message/ImageLightbox.vue", import.meta.url), "utf8");
  const mut = (from: string | RegExp, to: string) => {
    const out = src.replace(from as never, to);
    if (out === src) throw new Error(`反例自证：${from} 没被替换到，锚点已漂`);
    return out;
  };
  assert.ok(findPreviewCropIssues(mut("rounded-none object-contain", "rounded-[18px] object-contain")).length > 0,
    "加圆角必须命中");
  assert.ok(findPreviewCropIssues(mut('class="flex items-center justify-center" data-lightbox-stage',
    'class="flex items-center justify-center overflow-hidden" data-lightbox-stage')).length > 0,
    "裁剪祖先必须命中");
  assert.ok(findPreviewCropIssues(mut("rounded-none object-contain", "rounded-none object-cover")).length > 0,
    "cover 必须命中");
});

test("PC-01 反例自证：给 `.gosslan-menu` 写回 max-h-64 必须命中（不许空转）", () => {
  const broken = '<div class="gosslan-menu surface-float z-[80] max-h-64"></div>';
  const hits = findMenuHardMaxHeight(broken);
  assert.equal(hits.length, 1, `必须命中一处，实际：${JSON.stringify(hits)}`);
  assert.ok(hits[0].cls.includes("max-h-64"), "命中的必须是那处 max-h");
  // 不误伤：菜单条目 / 提示行 / 只在注释里出现的旧写法。
  const ok = `<div class="gosslan-menu-item max-h-64"></div><!-- <div class="gosslan-menu max-h-64"></div> -->`;
  assert.deepEqual(findMenuHardMaxHeight(ok), []);
});

// ---------------- CN：同心几何 ----------------------------

function concentricSources() {
  const root = join(import.meta.dirname, "..", "..");
  const read = (rel: string) => readFileSync(join(root, rel), "utf8");
  return {
    styleCss: read("src/style.css"),
    titleBar: read("src/components/TitleBar.vue"),
    layout: read("src/layouts/ResponsiveLayout.vue"),
    conversationList: read("src/components/ConversationList.vue"),
  };
}

test("CN-01/02：现树品牌底盘标记同心削角、右上角头像内距相等", () => {
  const src = concentricSources();
  const issues = checkConcentricGeometry(src);
  assert.deepEqual(issues, [], issues.map((i) => `L${i.line} ${i.message}`).join("\n"));
});

test("CN-01 反例自证：删掉标记的同心圆角必须红", () => {
  const src = concentricSources();
  const broken = src.layout.replace("h-11 w-11 rounded-[var(--gosslan-radius-orb-mark-44)]", "h-11 w-11");
  assert.notEqual(broken, src.layout, "锚点没命中：标记位图的 class 形状变了");
  const issues = checkConcentricGeometry({ ...src, layout: broken });
  assert.ok(
    issues.some((i) => i.message.includes("CN-01") && i.message.includes("44px")),
    `删掉 44px 标记的同心圆角必须报 CN-01，实际：${JSON.stringify(issues)}`,
  );
});

test("CN-01 反例自证：把内距算错（12px → 8px）必须红", () => {
  const src = concentricSources();
  const broken = src.styleCss.replace(
    "--gosslan-radius-orb-mark-44: calc(var(--gosslan-radius-xl) - 12px)",
    "--gosslan-radius-orb-mark-44: calc(var(--gosslan-radius-xl) - 8px)",
  );
  assert.notEqual(broken, src.styleCss, "锚点没命中：44px 标记的圆角 token 变了形状");
  const issues = checkConcentricGeometry({ ...src, styleCss: broken });
  assert.ok(
    issues.some((i) => i.message.includes("CN-01") && i.message.includes("12px")),
    `内距算错必须报 CN-01，实际：${JSON.stringify(issues)}`,
  );
});

test("CN-02 反例自证：边缘内距改回手写 12px 必须红", () => {
  const src = concentricSources();
  const broken = src.titleBar.replace(
    "pr-[var(--gosslan-caption-inset)]",
    "pr-3",
  );
  assert.notEqual(broken, src.titleBar, "锚点没命中：头像簇的 class 变了形状");
  const issues = checkConcentricGeometry({ ...src, titleBar: broken });
  assert.ok(
    issues.some((i) => i.message.includes("CN-02")),
    `边缘内距不读同源 token 必须报 CN-02，实际：${JSON.stringify(issues)}`,
  );
});

// ── SA. 屏幕边缘安全区：四条边一个口径（2026-11-07）────────────────────
// 用户 2026-11-07（安卓真机）：「看看通知是不是都在安全区域内，别压到通知栏和底部，
// 就像 iOS 的安全区域一样，不要太靠四个圆角的弧度内。」
// 真实视口取 390×844（常见安卓直板机），状态栏 / 手势条各 24px、圆角半径 24px。
const SA_VIEWPORT = { width: 390, height: 844 };
const SA_NOTICE_H = 120;

test("SA-01 崩溃恢复条：env=0 与 env=24 两种读数都不压状态栏 / 导航条 / 圆角", () => {
  const src = readFileSync(join(srcDir691, "components", "CrashNotice.vue"), "utf8");
  const code = code691(src);
  assert.match(code, /top:\s*calc\(var\(--gosslan-inset-top\) \+ 8px\)/, "恢复条顶部必须读统一出口 + 8px 缝");
  assert.match(code, /left:\s*var\(--gosslan-inset-left\)/, "左边必须读统一出口");
  assert.match(code, /right:\s*var\(--gosslan-inset-right\)/, "右边必须读统一出口");

  for (const envTop of [0, 24]) {
    const top = safeInsetPx(envTop, EDGE_STATUS_BAR_PX) + 8;
    const side = safeInsetPx(0, 8);
    const rect = { top, bottom: top + SA_NOTICE_H, left: side, right: SA_VIEWPORT.width - side };
    assert.deepEqual(
      findEdgeIntrusions(rect, SA_VIEWPORT),
      [],
      `env(safe-area-inset-top)=${envTop} 时恢复条压进了安全区：${JSON.stringify(rect)}`,
    );
  }
});

test("SA-01 反例自证：inset 去掉（top=8 / 侧边=0）必须红，贴角必须报圆角", () => {
  const bare = { top: 8, bottom: 8 + SA_NOTICE_H, left: 0, right: SA_VIEWPORT.width };
  const issues = findEdgeIntrusions(bare, SA_VIEWPORT);
  assert.ok(issues.some((i) => i.includes("状态栏")), "去掉顶部 inset 却没报状态栏：" + issues.join("; "));
  assert.ok(issues.some((i) => i.includes("圆角")), "贴角矩形却没报圆角：" + issues.join("; "));

  const cornerOnly = findEdgeIntrusions(
    { top: 0, bottom: 40, left: 0, right: 40 },
    { ...SA_VIEWPORT, statusBarPx: 0, navBarPx: 0 },
  );
  assert.ok(cornerOnly.some((i) => i.includes("左上圆角")), "左上角必须被圆角判据咬住：" + cornerOnly.join("; "));
  assert.equal(EDGE_CORNER_RADIUS_PX, 24);
});

test("SA-02 统一出口：除 style.css / 首屏骨架外，生产码里没有第二份 env(safe-area-inset-*)", () => {
  const files = walk691(srcDir691).map((f) => ({
    path: f.slice(srcDir691.length + 1).replaceAll("\\", "/"),
    src: readFileSync(f, "utf8"),
  }));
  assert.ok(files.length >= 200, "只扫到 " + files.length + " 份生产码 ⇒ 路径写错了，这条是在测空气");
  assert.deepEqual(findRawSafeAreaEnvIssues(files), [], "有人绕开统一出口裸写 env()");

  // 反例：新组件裸写必须红；定义处（style.css）与首屏骨架豁免。
  assert.equal(
    findRawSafeAreaEnvIssues([
      { path: "components/NewThing.vue", src: `<div :style="{ top: 'env(safe-area-inset-top)' }" />` },
    ]).length,
    1,
    "裸写 env 的新组件必须报红",
  );
  assert.deepEqual(
    findRawSafeAreaEnvIssues([{ path: "style.css", src: "--x: env(safe-area-inset-top);" }]),
    [],
    "变量定义处必须豁免",
  );
});

test("SA-03 证据链与同类：viewport-fit=cover / enableEdgeToEdge / 四枚变量 / 底部条都读出口", () => {
  const indexHtml = readFileSync(join(srcDir691, "..", "index.html"), "utf8");
  assert.match(indexHtml, /viewport-fit=cover/, "index.html 缺 viewport-fit=cover ⇒ env() 恒 0");

  const mainActivity = readFileSync(
    join(
      srcDir691,
      "..",
      "src-tauri/gen/android/app/src/main/java/com/gosslan/app/MainActivity.kt",
    ),
    "utf8",
  );
  assert.match(mainActivity, /enableEdgeToEdge\(\)/, "MainActivity 没开 edge-to-edge ⇒ WebView 没铺到状态栏下");

  const css = readFileSync(join(srcDir691, "style.css"), "utf8");
  for (const token of [
    "--gosslan-inset-top:",
    "--gosslan-inset-bottom:",
    "--gosslan-inset-left:",
    "--gosslan-inset-right:",
    "--gosslan-corner-safe:",
  ]) {
    assert.ok(css.includes(token), "统一出口缺 " + token);
  }
  assert.match(css, /html\.is-mobile\s*\{[^}]*--gosslan-inset-top-fallback:\s*24px/s, "移动端顶部回落必须非 0");
  assert.match(css, /html\.is-mobile\s*\{[^}]*--gosslan-inset-bottom-fallback:\s*24px/s, "移动端底部回落必须非 0");
  assert.match(css, /html\.is-mobile\s*\{[^}]*--gosslan-inset-side-fallback:\s*8px/s, "移动端侧面回落必须非 0");

  for (const rel of ["components/HangNotice.vue", "components/VersionMismatchNotice.vue"]) {
    const code = code691(readFileSync(join(srcDir691, rel), "utf8"));
    assert.match(code, /bottom:\s*calc\(var\(--gosslan-inset-bottom\)/, rel + " 的移动端底边没读统一出口");
  }
  const composer = code691(readFileSync(join(srcDir691, "components/ChatWindow.vue"), "utf8"));
  // 2026-11-09：键盘弹起时底部安全区已被 IME 占用，不能再叠一次（用户安卓截图：输入卡与键盘间空一大截）。
  // 两个分支都要在：关键盘跟手势条安全区、开键盘只留 8px。键盘状态必须走 utils/keyboardInsets（有单测）。
  assert.match(
    composer,
    // 2026-11-20：非键盘态底距从 8px 改成 16px（= 左右 px-4）——
    // 用户口径「输入卡相对父盒子的左/右/底三边距相等」；键盘态仍留 8px（IME 已占位）。
    /paddingBottom:\s*app\.keyboardOpen\s*\?\s*'8px'\s*:\s*'calc\(var\(--gosslan-inset-bottom\) \+ 16px\)'/,
    "输入区没跟手势条安全区（关闭时）/ 没在键盘弹起时去掉重复的安全区 / 底距不是 16px（三边距要相等）",
  );
  const appStore = code691(readFileSync(join(srcDir691, "stores/useAppStore.ts"), "utf8"));
  assert.match(appStore, /resolveKeyboardState\(/, "键盘判定没走 utils/keyboardInsets（Android resize 会被补两次）");
  // 基线必须回写：不回写时 shrink 永远拿第一次的 base 比，Android 双补偿/漏判会回来。
  assert.match(appStore, /baseline = \{ base: next\.base, baseWidth: next\.baseWidth \}/, "键盘基线没有回写");
});

// ── TB. 标题栏镜像：平台 → 头像簇所在侧（2026-11-07）────────────────────
// 用户 2026-11-07（Windows）：「三大金刚键是在右边，那头像应该是相对称的、在左边居左然后对称显示」。
const TB_FIXTURE = {
  titleBar: readFileSync(join(srcDir691, "components", "TitleBar.vue"), "utf8"),
  layout: readFileSync(join(srcDir691, "layouts", "ResponsiveLayout.vue"), "utf8"),
  styleCss: readFileSync(join(srcDir691, "style.css"), "utf8"),
};

test("TB-01 真实树：macOS 头像簇靠右、Windows 靠左，两侧内距同源且等于头像纵向内距", () => {
  assert.deepEqual(checkTitlebarMirror(TB_FIXTURE), [], "标题栏镜像契约已漂");

  // 口径写死成断言：镜像的是「按钮在哪侧」，不是整条翻转。
  const cls = TB_FIXTURE.titleBar.match(/isMac\s*\?\s*'([^']*)'\s*:\s*'([^']*)'/);
  assert.ok(cls, "头像簇必须显式表达平台镜像");
  assert.match(cls[1], /\bml-auto\b/, "macOS（红绿灯在左）头像簇必须靠右");
  assert.match(cls[1], /pr-\[var\(--gosslan-caption-inset\)\]/, "macOS 右侧内距必须读同源 token");
  assert.doesNotMatch(cls[2], /\bml-auto\b/, "Windows（三键在右）头像簇必须靠左");
  assert.match(cls[2], /\bflex-row-reverse\b/, "Windows 组内顺序必须镜像（头像在最左）");
  assert.match(cls[2], /pl-\[var\(--gosslan-caption-inset\)\]/, "Windows 左侧内距必须读同一个 token");
  assert.equal(
    TB_FIXTURE.styleCss.match(/--gosslan-caption-avatar\s*:\s*(\d+)px/)?.[1],
    "28",
    "头像尺寸 token 应为 28px",
  );
  assert.equal(
    (40 - 28) / 2,
    6,
    "内距 = (title-h 40 − avatar 28)/2 = 6 —— 距上 = 距左/右，才与窗角同圆心",
  );
});

test("TB-01 反例自证：Windows 仍把头像簇放右侧（ml-auto）必须红", () => {
  const broken = TB_FIXTURE.titleBar.replace(
    "'flex-row-reverse pl-[var(--gosslan-caption-inset)]'",
    "'ml-auto pr-[var(--gosslan-caption-inset)]'",
  );
  assert.notEqual(broken, TB_FIXTURE.titleBar, "fixture 没替换成功 ⇒ 这条在测空气");
  const msgs = checkTitlebarMirror({ ...TB_FIXTURE, titleBar: broken })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /Windows 分支仍用 `ml-auto`/, msgs);
});

test("TB-01 反例自证：一侧内距改成 12px 必须红（不再等距、也不同心）", () => {
  const broken = TB_FIXTURE.titleBar.replace("pl-[var(--gosslan-caption-inset)]", "pl-3");
  assert.notEqual(broken, TB_FIXTURE.titleBar, "fixture 没替换成功 ⇒ 这条在测空气");
  const msgs = checkTitlebarMirror({ ...TB_FIXTURE, titleBar: broken })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /两平台内距不等/, msgs);
});

test("TB-01 反例自证：内距 token 改成手写死值必须红（六边形不同源）", () => {
  const broken = TB_FIXTURE.styleCss.replace(
    "--gosslan-caption-inset: calc((var(--gosslan-title-h) - var(--gosslan-caption-avatar)) / 2);",
    "--gosslan-caption-inset: 6px;",
  );
  assert.notEqual(broken, TB_FIXTURE.styleCss, "fixture 没替换成功 ⇒ 这条在测空气");
  const msgs = checkTitlebarMirror({ ...TB_FIXTURE, styleCss: broken })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /必须是 `calc\(/, msgs);
});

test("TB-01 反例自证：标题改回流式居中（不脱离布局）必须红", () => {
  const broken = TB_FIXTURE.titleBar.replace(
    "pointer-events-none absolute inset-0 flex items-center justify-center px-3",
    "pointer-events-none flex flex-1 items-center justify-center px-3",
  );
  assert.notEqual(broken, TB_FIXTURE.titleBar, "fixture 没替换成功 ⇒ 这条在测空气");
  const msgs = checkTitlebarMirror({ ...TB_FIXTURE, titleBar: broken })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /标题必须绝对居中/, msgs);
});

// TB-02：平台模拟的矩形读数（不是真机读数；真机仍需 Windows/macOS 各截一张角部特写）。
// 口径：距上 = 距左（Windows）/ 距右（macOS），容差 ≤1px。
test("TB-02 平台模拟：Windows 头像距左 6 / 距上 6；macOS 距右 6 / 距上 6", () => {
  const base = { viewportWidth: 1280, titleH: 40, avatarPx: 28, insetPx: 6 };
  const win = captionAvatarRect({ ...base, platform: "windows" });
  const mac = captionAvatarRect({ ...base, platform: "macos" });

  assert.equal(win.x, 6, "Windows：头像左缘距窗口左边 = inset");
  assert.equal(win.y, 6, "Windows：头像上缘距标题栏上边 = inset");
  assert.ok(Math.abs(win.topGap - win.sideGap) <= 1, `Windows 距上 ${win.topGap} ≠ 距左 ${win.sideGap}`);

  assert.equal(mac.x, 1280 - 6 - 28, "macOS：头像右缘距窗口右边 = inset");
  assert.equal(mac.y, 6, "macOS：头像上缘距标题栏上边 = inset");
  assert.ok(Math.abs(mac.topGap - mac.sideGap) <= 1, `macOS 距上 ${mac.topGap} ≠ 距右 ${mac.sideGap}`);

  // 反例自证：Windows 若仍按 macOS 的右侧公式摆，x 会落到 1246，与左侧 inset 不等。
  const wrong = captionAvatarRect({ ...base, platform: "macos" });
  assert.notEqual(wrong.x, win.x, "两侧镜像必须产生不同的 x —— 否则这条在测空气");
  assert.ok(Math.abs(wrong.x - 6) > 1, `反例：Windows 放右时距左应为 1246px，实际 ${wrong.x}`);
});

// ── ED. 输入框「一个表情 = 一个字」的删除契约（2026-11-07）────────────────
// 用户 2026-11-07 安卓真机：「两个表情连着时按一下删除，两个同时被删」。
const ED_FIXTURE = {
  composer: readFileSync(join(srcDir691, "components", "chat", "MessageComposer.vue"), "utf8"),
  graphemes: readFileSync(join(srcDir691, "utils", "graphemes.ts"), "utf8"),
};

test("ED-01 真实树：退格/前向删都走字素簇入口，normalizeEmpty 不吞表情 token", () => {
  assert.deepEqual(checkComposerUnitDelete(ED_FIXTURE), [], "输入框删除契约已漂");
});

test("ED-02 反例自证：改回「交给浏览器」+ 按 UTF-16 删，必须红", () => {
  const brokenComposer = ED_FIXTURE.composer
    // 1. Backspace 不再接管（旧形状：放给浏览器默认行为）
    .replace(
      /if \(deleteOneUnitBeforeCaret\(\)\) \{/,
      "if (false) {",
    )
    // 2. 前向删也不再接管
    .replace(/if \(deleteOneUnitAfterCaret\(\)\) \{/, "if (false) {")
    // 3. 原生 emoji 改回按 UTF-16 单位删
    .replace(/node\.deleteData\(start, offset - start\);/, "node.deleteData(offset - 1, 1);")
    // 4. 旧实现回潮
    .replace("function tokenRangeBeforeCaret", "function deleteMentionBeforeCaret");
  assert.notEqual(brokenComposer, ED_FIXTURE.composer, "fixture 没替换成功 ⇒ 这条在测空气");
  const msgs = checkComposerUnitDelete({ ...ED_FIXTURE, composer: brokenComposer })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /Backspace 必须走/, msgs);
  assert.match(msgs, /Delete 必须走/, msgs);
  assert.match(msgs, /按 UTF-16 单位删/, msgs);
  assert.match(msgs, /deleteMentionBeforeCaret/, msgs);
});

test("ED-03 反例自证：normalizeEmpty 只看文本 → 只剩表情时会被清空，必须红", () => {
  const broken = ED_FIXTURE.composer.replace(
    /if \(el\.querySelector\("\.mention-token, \.emoji-token"\)\) return;/,
    "",
  );
  assert.notEqual(broken, ED_FIXTURE.composer, "fixture 没替换成功 ⇒ 这条在测空气");
  const msgs = checkComposerUnitDelete({ ...ED_FIXTURE, composer: broken })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /normalizeEmpty.*token/s, msgs);
});

test("ED-04 反例自证：graphemes 退回自己数 code unit（无 Segmenter）必须红", () => {
  const broken = ED_FIXTURE.graphemes
    .replace(/Intl as unknown as \{/, "({} as unknown as {")
    .replace(/granularity: "grapheme"/g, 'granularity: "word"');
  const msgs = checkComposerUnitDelete({ ...ED_FIXTURE, graphemes: broken })
    .map((i) => i.message)
    .join("\n");
  assert.match(msgs, /Intl\.Segmenter|Segmenter/, msgs);
  assert.match(msgs, /granularity/, msgs);
});


// ---------------- PG：弹窗 / 整页几何基线（用户 2026-11-07 实测） ----------------

const PG_SRC = join(import.meta.dirname, "..");

/** 弹窗标题、header 插槽、页脚的横向基线与纵向间距：三处必须同一档。 */
function modalGapProblems(modal: string, css: string): string[] {
  const bad: string[] = [];
  if (!/--gosslan-modal-gap:\s*1rem;/.test(css)) {
    bad.push("`--gosslan-modal-gap` 必须定义成 1rem（16px）");
  }
  if (!/--gosslan-modal-pad:\s*var\(--gosslan-scroll-inset\);/.test(css)) {
    bad.push("`--gosslan-modal-pad` 必须与 `--gosslan-scroll-inset` 同档（上/右/左边距相等）");
  }
  const needs = [
    ["mb-[var(--gosslan-modal-gap)] flex shrink-0 items-start", "标题"],
    ["mb-[var(--gosslan-modal-gap)] shrink-0 px-[var(--gosslan-scroll-inset)]", "header 插槽"],
    ["mt-[var(--gosslan-modal-gap)] shrink-0 px-[var(--gosslan-scroll-inset)]", "footer"],
    [
      "border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-[var(--gosslan-scroll-inset)]",
      "fullscreen 头部",
    ],
    ["py-[var(--gosslan-modal-pad)]", "卡片四周外边距"],
  ];
  for (const [snippet, name] of needs) {
    if (!modal.includes(snippet)) {
      bad.push(`弹窗${name}没有落在 --gosslan-modal-gap / --gosslan-modal-pad / --gosslan-scroll-inset 上`);
    }
  }
  // 2026-12-18 用户截图：右上角关闭钮离上边 20、右边 16 不等；标题行与关闭钮（h-7=28）也不同高。
  if (!/class="line-clamp-2 min-w-0 flex-1 break-words text-title font-semibold leading-7"/.test(modal)) {
    bad.push("弹窗标题行高必须是 leading-7（与关闭钮 h-7 同高，首行与关闭钮垂直居中对齐）");
  }
  if (/\bsurface-modal[^"]*\bpy-5\b/.test(modal)) {
    bad.push("弹窗卡片不许再写死 py-5（会与横向 16px 基线不等；统一走 --gosslan-modal-pad）");
  }
  return bad;
}

test("PG-01 弹窗 header 与内容左右同基线、纵向间距定一档（不是 12/16 两种）", () => {
  const css = readFileSync(join(PG_SRC, "style.css"), "utf8");
  const modal = readFileSync(join(PG_SRC, "components", "BaseModal.vue"), "utf8");
  assert.deepEqual(modalGapProblems(modal, css), []);
});

test("PG-01 反例自证：header 插槽退回 mb-3 / 去掉横向 token 必须红", () => {
  const css = readFileSync(join(PG_SRC, "style.css"), "utf8");
  const modal = readFileSync(join(PG_SRC, "components", "BaseModal.vue"), "utf8");
  const broken = modal.replace(
    "mb-[var(--gosslan-modal-gap)] shrink-0 px-[var(--gosslan-scroll-inset)]",
    "mb-3 shrink-0 px-3",
  );
  assert.notEqual(broken, modal, "fixture 没替换成功 ⇒ 这条在测空气");
  assert.match(modalGapProblems(broken, css).join("\n"), /header 插槽/, "旧写法必须被抓到");
});

test("PG-01 反例自证：卡片退回 py-5 / 标题行高退回 leading-6 必须红（标题栏四边距标准）", () => {
  const css = readFileSync(join(PG_SRC, "style.css"), "utf8");
  const modal = readFileSync(join(PG_SRC, "components", "BaseModal.vue"), "utf8");
  const wrongPad = modal.replace("py-[var(--gosslan-modal-pad)]", "py-5");
  assert.notEqual(wrongPad, modal, "fixture 没替换成功 ⇒ 卡片 pad 锚点漂了");
  assert.match(modalGapProblems(wrongPad, css).join("\n"), /py-5|卡片四周/, "py-5 必须被抓到");
  const wrongLeading = modal.replace("font-semibold leading-7", "font-semibold leading-6");
  assert.notEqual(wrongLeading, modal, "fixture 没替换成功 ⇒ 标题行高锚点漂了");
  assert.match(modalGapProblems(wrongLeading, css).join("\n"), /标题行高/, "leading-6 必须被抓到");
});

/** 内容基线：页头、看板头部、工具行、列表内容都必须在 `--gosslan-scroll-inset` 上。 */
function pageInsetProblems(board: string, panel: string, modal: string): string[] {
  const bad: string[] = [];
  const inset = "px-[var(--gosslan-scroll-inset)]";
  const header = board.slice(board.indexOf("<!-- 头部"), board.indexOf("<!-- 工具行"));
  const toolbar = board.slice(board.indexOf("<!-- 工具行"), board.indexOf("<!-- 内容区"));
  if (!header.includes(inset)) {
    bad.push("看板头部没有常驻 `--gosslan-scroll-inset` ⇒ 「0/1 已完成」贴边、与列表错位");
  }
  if (!toolbar.includes(inset)) {
    bad.push("筛选工具行没有常驻 `--gosslan-scroll-inset` ⇒ 第一条 chip 的左缘与内容卡错位");
  }
  // 分形态两套基线是错的：同一个看板在弹窗 / 独立窗口 / 整页里必须落在同一条竖线。
  if (/\bpageInset\b/.test(board) || panel.includes(":page-inset")) {
    bad.push("条件内距（pageInset）又回来了 ⇒ 弹窗/独立窗口会比整页少 16px");
  }
  if (!modal.includes("bg-[var(--gosslan-panel)] px-[var(--gosslan-scroll-inset)]")) {
    bad.push("fullscreen 页头不再是 16px 基线 ⇒ 标题与内容错位");
  }
  return bad;
}

test("PG-02 整页/弹窗/独立窗口：页头 / 工具行 / 列表落在同一条 16px 竖线", () => {
  const board = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  const panel = readFileSync(join(PG_SRC, "components", "GroupTasksPanel.vue"), "utf8");
  const modal = readFileSync(join(PG_SRC, "components", "BaseModal.vue"), "utf8");
  assert.deepEqual(pageInsetProblems(board, panel, modal), []);
});

test("PG-02 反例自证：抽掉工具行的内距必须红", () => {
  const board = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  const panel = readFileSync(join(PG_SRC, "components", "GroupTasksPanel.vue"), "utf8");
  const modal = readFileSync(join(PG_SRC, "components", "BaseModal.vue"), "utf8");
  // 2026-12-15 工具区拆成两行（主视图标签 + 次级筛选），两行都必须常驻 inset ⇒
  // 反例把看板里的 inset 全部抽掉（否则另一行仍带着 inset，判据读不到缺口）。
  const broken = board.replaceAll("px-[var(--gosslan-scroll-inset)]", "");
  assert.notEqual(broken, board, "fixture 没替换成功 ⇒ 这条在测空气");
  assert.match(pageInsetProblems(broken, panel, modal).join("\n"), /工具行/, "必须指出错位");
});

test("PG-02 反例自证：头部退回条件内距也必须红", () => {
  const board = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  const panel = readFileSync(join(PG_SRC, "components", "GroupTasksPanel.vue"), "utf8");
  const modal = readFileSync(join(PG_SRC, "components", "BaseModal.vue"), "utf8");
  const broken = board.replace(
    "flex items-center justify-between gap-2 px-[var(--gosslan-scroll-inset)] pb-2",
    "flex items-center justify-between gap-2 pb-2",
  );
  assert.notEqual(broken, board, "fixture 没替换成功 ⇒ 这条在测空气");
  assert.match(pageInsetProblems(broken, panel, modal).join("\n"), /看板头部/, "必须指出贴边");
});

/** 网络诊断只许 BaseModal 那一层滚动（子列表也不许再套），且不得恢复 ambient 诊断区。 */
function diagPanelProblems(src: string): string[] {
  const bad: string[] = [];
  if (/max-h-\[75vh\]/.test(src)) bad.push("内容区又自带 max-h-[75vh] ⇒ 双层滚动条回来了");
  if (/scrollbar-both[^"]*overflow-y-auto/.test(src)) bad.push("内容区又套了一层 overflow-y-auto");
  // 子列表同样不许（用户 2026-11-08：「一页只有一层滚动条，子列表不应再套一层」）：
  // 半屏高的小格会把滚轮吃掉，下面的内容得"剥洋葱"一样一格一格滑。
  // 担心列表太长就压数据源的上界（群文件日志只留最近 50 行），不要再靠 CSS 限高。
  const scrollClasses = [...src.matchAll(/class="([^"]*)"/g)]
    .map((m) => m[1])
    .filter((cls) => /\bmax-h-|\boverflow-(?:y-)?auto\b/.test(cls));
  if (scrollClasses.length) {
    bad.push(
      `又出现 ${scrollClasses.length} 处自带限高/滚动的子列表 ⇒ 一页只剩一层滚动条的约定被破坏`,
    );
  }
  if (/ambientProbe|bgProbe|diag\.bg/.test(src)) bad.push("已退役的背景动效诊断区又回来了");
  return bad;
}

test("PG-03 网络诊断：单层滚动 + 无 ambient 诊断区", () => {
  const src = readFileSync(join(PG_SRC, "components", "DevDiagPanel.vue"), "utf8");
  assert.deepEqual(diagPanelProblems(src), []);
});

test("PG-03 反例自证：把内层 max-h/overflow 写回去必须红", () => {
  const fixture = '<div class="scrollbar-both max-h-[75vh] space-y-5 overflow-y-auto text-xs">';
  assert.match(diagPanelProblems(fixture).join("\n"), /双层滚动条/, "旧写法必须被抓到");
});

test("PG-03 反例自证：子列表限高（max-h-48）也必须红", () => {
  // 2026-11-08 之前就是这个形状：四处子列表各带 max-h-48 + overflow-y-auto，
  // 而当时只盯 max-h-[75vh]，于是"一页一层滚动条"的约定只落在正文、没落到列表上。
  const fixture = '<div class="mt-1 max-h-48 space-y-0.5 overflow-y-auto font-mono text-caption">';
  assert.match(diagPanelProblems(fixture).join("\n"), /子列表/, "子列表限高必须被抓到");
});

function appleSquareIconProblems(svg: string) {
  const problems: string[] = [];
  if (/<rect\b[^>]*\brx=/.test(svg)) problems.push("Apple 母版不得预先画圆角");
  if (!svg.includes('fill="#2450D6"')) problems.push("Apple 母版不是 D3.2 蓝色");
  if (!svg.includes("M292 830V612C292 476")) problems.push("Apple 母版不是 D3.2 门型");
  return problems;
}

function pngColorType(path: string) {
  const png = readFileSync(path);
  assert.equal(png.toString("latin1", 0, 8), "\x89PNG\r\n\x1a\n", `${path} 不是 PNG`);
  return png[25];
}

function androidMipmapFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    return entry.isDirectory() ? androidMipmapFiles(path) : [path];
  });
}

test("PG-04 Windows 的 icon.ico 必须走圆角源图（Windows 11 不会替你加圆角）", () => {
  const script = readFileSync(join(PG_SRC, "..", "scripts", "build-app-icons.mjs"), "utf8");
  assert.match(
    script,
    /runIcon\(join\(brand, "app-icon-rounded\.svg"\), windowsDir\);[\s\S]*?cpSync\(join\(windowsDir, "icon\.ico"\), join\(outDir, "icon\.ico"\)\);/,
    "圆角源图那一趟没有复制 icon.ico ⇒ Windows 任务栏又是方块",
  );
});

test("PG-04 反例自证：删掉 icon.ico 的复制必须红", () => {
  const script = readFileSync(join(PG_SRC, "..", "scripts", "build-app-icons.mjs"), "utf8");
  const broken = script.replace('cpSync(join(windowsDir, "icon.ico"), join(outDir, "icon.ico"));', "");
  assert.notEqual(broken, script, "fixture 没替换成功 ⇒ 这条在测空气");
  const re =
    /runIcon\(join\(brand, "app-icon-rounded\.svg"\), windowsDir\);[\s\S]*?cpSync\(join\(windowsDir, "icon\.ico"\), join\(outDir, "icon\.ico"\)\);/;
  assert.equal(re.test(broken), false, "删掉 icon.ico 复制后判据仍为绿 ⇒ 判据空转");
});

test("PG-04 托盘默认图标必须走圆角母版", () => {
  const brand = join(PG_SRC, "..", "designs", "gosslan-redesign", "brand");
  const manifest = JSON.parse(readFileSync(join(brand, "icon-manifest.json"), "utf8"));
  assert.equal(manifest.default, "app-icon-rounded.svg");
  assert.match(readFileSync(join(brand, manifest.default), "utf8"), /<clipPath/);
  assert.equal(pngColorType(join(PG_SRC, "..", "src-tauri", "icons", "icon.png")), 6);
});

test("PG-04 Apple 母版必须是 D3.2 方形不透明画布", () => {
  for (const name of ["app-icon-light.svg", "app-icon-macos.svg", "app-icon-ios.svg"]) {
    const svg = readFileSync(join(PG_SRC, "..", "designs", "gosslan-redesign", "brand", name), "utf8");
    assert.deepEqual(appleSquareIconProblems(svg), [], name);
  }
  const macos = readFileSync(join(PG_SRC, "..", "designs", "gosslan-redesign", "brand", "app-icon-macos.svg"), "utf8");
  const broken = macos.replace('fill="#2450D6"', 'rx="229" fill="#2450D6"');
  assert.notEqual(broken, macos, "fixture 没替换成功 ⇒ 这条在测空气");
  assert.match(appleSquareIconProblems(broken).join("\n"), /不得预先画圆角/);
});

test("PG-04 light/iOS 母版必须真实接入生成链，不能只是文档摆设", () => {
  const script = readFileSync(join(PG_SRC, "..", "scripts", "build-app-icons.mjs"), "utf8");
  const lightCall = 'runIcon(join(brand, "app-icon-light.svg"), lightDir);';
  const iosCall = 'runIcon(join(brand, "app-icon-ios.svg"), iosDir);';
  const iosCopy = 'cpSync(join(iosDir, "ios"), join(outDir, "ios"), { recursive: true, force: true });';
  for (const anchor of [lightCall, iosCall, iosCopy]) assert.ok(script.includes(anchor), `缺接线：${anchor}`);
  assert.match(script, /resizePng\(join\(lightDir, "ios", "AppIcon-512@2x\.png"\), join\(brand, "png", `app-icon-\$\{size\}\.png`\), size, size\)/);
  assert.ok(
    script.indexOf(iosCopy) < script.indexOf('join(root, "scripts", "archive", "flatten-ios-icons.mjs")'),
    "iOS 母版产物必须先覆盖，再去 alpha",
  );
  const broken = script.replace(iosCall, "");
  assert.notEqual(broken, script, "反例 fixture 没替换成功");
  assert.equal(broken.includes(iosCall), false, "删掉 iOS 母版调用后判据仍为绿");
});

test("PG-04 前端 app-mark 必须与 D3.2 light 256px 母版逐字节一致", () => {
  const root = join(PG_SRC, "..");
  const script = readFileSync(join(root, "scripts", "build-app-icons.mjs"), "utf8");
  const copyCall = 'cpSync(join(brand, "png", "app-icon-256.png"), join(root, "src", "assets", "app-mark.png"));';
  assert.ok(script.includes(copyCall), "npm run icon 没有同步前端 app-mark");
  const broken = script.replace(copyCall, "");
  assert.notEqual(broken, script, "反例 fixture 没替换成功");
  assert.equal(broken.includes(copyCall), false, "删掉同步后判据仍为绿");
  assert.deepEqual(
    readFileSync(join(root, "src", "assets", "app-mark.png")),
    readFileSync(join(root, "designs", "gosslan-redesign", "brand", "png", "app-icon-256.png")),
    "app-mark 仍是旧资源，或没有从 D3.2 light 母版生成",
  );
});

test("PG-04 Android 三层必须从 D3.2 派生并保留主题图标门洞", () => {
  const brand = join(PG_SRC, "..", "designs", "gosslan-redesign", "brand");
  const fg = readFileSync(join(brand, "app-icon-android-fg.svg"), "utf8");
  const bg = readFileSync(join(brand, "app-icon-android-bg.svg"), "utf8");
  const mono = readFileSync(join(brand, "app-icon-android-mono.svg"), "utf8");
  const manifest = JSON.parse(readFileSync(join(brand, "icon-manifest.json"), "utf8"));
  assert.match(fg, /scale\(0\.66\)/);
  assert.match(fg, /M292 830V612C292 476/);
  assert.doesNotMatch(fg, /<rect\b/);
  assert.match(bg, /fill="#2450D6"/);
  assert.match(mono, /fill-rule="evenodd"/);
  assert.match(mono, /M292 830V612C292 476/);
  assert.doesNotMatch(mono, /url\(#(?:opening|innerShade)\)/);
  assert.equal(manifest.bg_color, "#2450D6");
});

test("PG-04 iOS 产物必须是无 alpha 的 RGB PNG", () => {
  const iosDir = join(PG_SRC, "..", "src-tauri", "icons", "ios");
  const files = readdirSync(iosDir).filter((name) => name.endsWith(".png"));
  assert.equal(files.length, 18);
  for (const name of files) assert.equal(pngColorType(join(iosDir, name)), 2, name);
});

test("PG-04 Android 工程资源必须与图标生成产物一致", () => {
  const source = join(PG_SRC, "..", "src-tauri", "icons", "android");
  const generated = join(PG_SRC, "..", "src-tauri", "gen", "android", "app", "src", "main", "res");
  const files = androidMipmapFiles(source).filter((path) => path.includes("mipmap-"));
  assert.ok(files.length >= 26);
  for (const path of files) {
    const relative = path.slice(source.length + 1);
    const png = readFileSync(path);
    if (path.endsWith(".png")) {
      const density = relative.match(/mipmap-(mdpi|hdpi|xhdpi|xxhdpi|xxxhdpi)/)?.[1];
      assert.ok(density, relative);
      const base = ({ mdpi: 48, hdpi: 72, xhdpi: 96, xxhdpi: 144, xxxhdpi: 192 } as Record<string, number>)[density] ?? 48;
      const adaptiveLayer = /ic_launcher_(?:foreground|background|monochrome)\.png$/.test(relative);
      const expected = adaptiveLayer ? base * 2.25 : base;
      assert.equal(png.readUInt32BE(16), expected, `${relative}: width`);
      assert.equal(png.readUInt32BE(20), expected, `${relative}: height`);
    }
    assert.deepEqual(readFileSync(path), readFileSync(join(generated, relative)), relative);
  }
});

test("PG-04 生成器必须自动同步 Android 并去掉 iOS alpha", () => {
  const script = readFileSync(join(PG_SRC, "..", "scripts", "build-app-icons.mjs"), "utf8");
  assert.match(script, /cpSync\(androidDir, androidResDir, \{ recursive: true, force: true \}\);/);
  const resizeCall = 'resizePng(join(androidDir, "mipmap-xhdpi", name), join(androidDir, "mipmap-hdpi", name), 72, 72);';
  assert.ok(script.includes(resizeCall));
  const withoutResize = script.replace(resizeCall, "");
  assert.notEqual(withoutResize, script, "hdpi 归一化 fixture 没替换成功");
  assert.equal(withoutResize.includes(resizeCall), false, "删掉 hdpi 归一化后判据仍为绿");
  assert.match(script, /execFileSync\(process\.execPath, \[tauriCli, "icon", input, "-o", output\]/);
  assert.match(script, /execFileSync\(process\.execPath, \[join\(root, "scripts", "archive", "flatten-ios-icons\.mjs"\)\]/);
  const broken = script.replace('execFileSync(process.execPath, [join(root, "scripts", "archive", "flatten-ios-icons.mjs")]', "");
  assert.notEqual(broken, script, "fixture 没替换成功 ⇒ 这条在测空气");
  assert.doesNotMatch(broken, /execFileSync\(process\.execPath, \[join\(root, "scripts", "archive", "flatten-ios-icons\.mjs"\)\]/);
});

test("PG-05 「传输队列」改名与图标：中英文与入口一起换，旧名不许回流", () => {
  const zh = readFileSync(join(PG_SRC, "i18n", "locales", "zh-cn.ts"), "utf8");
  const en = readFileSync(join(PG_SRC, "i18n", "locales", "en-us.ts"), "utf8");
  const list = readFileSync(join(PG_SRC, "components", "ConversationList.vue"), "utf8");
  assert.match(zh, /"task\.center": "传输队列"/);
  assert.match(zh, /"task\.title": "传输队列"/);
  assert.doesNotMatch(zh, /任务中心/, "旧名「任务中心」还在文案里");
  assert.match(en, /"task\.center": "Transfer queue"/);
  assert.doesNotMatch(en, /Task center/i);
  assert.match(list, /name="arrow-right-left"/, "入口图标没换成传输语义");
  // 反例自证：旧名一旦写回，匹配器必须咬住。
  assert.match('"task.center": "任务中心"', /任务中心/);
});

test("TD-01 群任务草稿弹窗：宽度放宽，描述框最小高度 + 随内容长高（8 行封顶）", () => {
  const src = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  assert.deepEqual(checkTodoDraftForm(src), [], "真实源码必须零告警");
});

test("TD-01 反例自证：弹窗宽度改回 max-w-lg 必须红", () => {
  const src = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  const narrowed = src.replace('width="max-w-2xl"', 'width="max-w-lg"');
  assert.notEqual(narrowed, src, "fixture 没替换成功 ⇒ 这条在测空气");
  const issues = checkTodoDraftForm(narrowed);
  assert.ok(issues.some((i) => /TD-01/.test(i.message)), "宽度改回旧值后判据仍为绿 ⇒ 判据空转");
});

test("TD-01 反例自证：给描述框加死高度（h-24）必须红", () => {
  const src = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  const fixed = src.replace(
    'class="gosslan-field min-h-[8.5rem] w-full resize-none',
    'class="gosslan-field h-24 min-h-[8.5rem] w-full resize-none',
  );
  assert.notEqual(fixed, src, "fixture 没替换成功 ⇒ 这条在测空气");
  const issues = checkTodoDraftForm(fixed);
  assert.ok(issues.some((i) => /TD-02/.test(i.message) && /死高度/.test(i.message)), "死高度没被抓到 ⇒ 判据空转");
});

test("TD-01 反例自证：描述框改回 resize-y / 摘掉统一自增高必须红", () => {
  const src = readFileSync(join(PG_SRC, "components", "GroupTasksBoard.vue"), "utf8");
  const broken = src.replace("resize-none px-3 py-2", "resize-y px-3 py-2");
  assert.notEqual(broken, src, "fixture 没替换成功 ⇒ 这条在测空气");
  const issues = checkTodoDraftForm(broken);
  assert.ok(issues.some((i) => /TD-02/.test(i.message) && /resize-none/.test(i.message)), "resize-y 没被抓到 ⇒ 判据空转");

  const noAutoGrow = src.replace("useAutoGrowTextarea(draftDescEl", "resize(draftDescEl");
  assert.notEqual(noAutoGrow, src, "fixture 没替换成功（自增高锚点漂了）");
  const issues2 = checkTodoDraftForm(noAutoGrow);
  assert.ok(issues2.some((i) => /TD-02/.test(i.message) && /自增高/.test(i.message)), "摘掉统一自增高没被抓到 ⇒ 判据空转");
});

test("预览手势接线：起点与当前位置分家、手势挂在图片区域容器上（2026-11-09 用户报滑动不翻页）", () => {
  const file = join(import.meta.dirname, "..", "components", "message", "ImageLightbox.vue");
  const src = readFileSync(file, "utf8");
  const upOf = (s: string) => {
    const a = s.indexOf("function onPointerUp(");
    const b = s.indexOf("function onShadePointerDown(");
    return a >= 0 && b > a ? s.slice(a, b) : "";
  };
  // ① 起点必须取 `swipeStart`；`pointers` 是 move 时的当前位置（拿它算 dx 会恒为 0）。
  const startIsStable = (s: string) => {
    const up = upOf(s);
    return /const start = swipeStart;/.test(up) && !/pointers\.get\(/.test(up);
  };
  // ② pointerdown 必须挂在 `setDialogRef` 那一层（整块图片区域，含黑边/上下留白），
  //    img 上不再单独接管 —— 只挂 img 时手指落在黑边就没有手势链。
  const handlersOnStage = (s: string) => {
    const imgTag = s.match(/<motion\.img[\s\S]*?\/>/)?.[0] ?? "";
    return /:ref="setDialogRef"[\s\S]{0,1200}?@pointerdown="onPointerDown"/.test(s)
      && !/@pointerdown=/.test(imgTag);
  };
  assert.ok(upOf(src).length > 0, "锚点没命中：`onPointerUp` / `onShadePointerDown` 的形状变了");
  assert.ok(startIsStable(src), "`onPointerUp` 必须用 `swipeStart` 当起点（pointers 已被 move 改写成当前位置）");
  assert.ok(handlersOnStage(src), "pointer 手势必须挂在图片区域容器上（img 单独接管 ⇒ 黑边滑不动）");

  const revertStart = src.replace("const start = swipeStart;", "const start = pointers.get(e.pointerId);");
  assert.notEqual(revertStart, src, "锚点没命中：起点的赋值语句变了");
  assert.ok(!startIsStable(revertStart), "把起点改回 pointers.get 必须判红（dx 恒 0 ⇒ 永远不切图）");

  const noStageDown = src.replace('          @pointerdown="onPointerDown"\n', "");
  assert.notEqual(noStageDown, src, "锚点没命中：容器上的 pointerdown 绑定变了");
  assert.ok(!handlersOnStage(noStageDown), "把容器上的 pointerdown 摘掉必须判红（黑边不再起手势）");

  const backOnImg = src.replace(
    '              @dblclick="toggleFullscreen"',
    '              @dblclick="toggleFullscreen"\n              @pointerdown="onPointerDown"',
  );
  assert.notEqual(backOnImg, src, "锚点没命中：img 上的 dblclick 绑定变了");
  assert.ok(!handlersOnStage(backOnImg), "把 pointerdown 加回 img 必须判红（黑边又滑不动）");
});

// ---------------- 「我的网络」：本机是观察端点，不是网络中心 ----------------
//
// 网络拓扑可视化方案（docs/notes/network-topology-visualization-plan-2026-11-16.md）
// 阶段 1 的硬要求：去掉「合成中转节点是真实设备」的表达、页面名说清「本机观察」、
// 图与列表同源、路径类型分开表达。判据按**源码形状**钉，防回退。

test("「我的网络」：不画合成中转节点、页面名说清「本机观察」、图与列表同源", () => {
  const root = join(import.meta.dirname, "..");
  const read = (p: string) => readFileSync(join(root, p), "utf8");
  const page = read("components/NetworkTopology.vue");

  // ① 合成中转节点不许回到图上：中转是**路径类型**，不是设备。
  assert.ok(
    !/HUB_RELAY|HUB_MESH|kind:\s*"hub"/.test(page),
    "合成中转节点不许回��图上（那会被读成真实设备）",
  );
  assert.ok(!page.includes("topology.hub."), "旧的中枢文案不许再用");
  // ② 布局必须走语义层的邻域布局（本机在侧边/底部锚点，不是中心）。
  assert.ok(
    page.includes("layoutNeighborhood("),
    "布局必须走语义层的邻域布局（本机是观察端点）",
  );
  assert.ok(
    !page.includes("layoutRadial("),
    "旧的自中心放射布局不许复活（那读成「本机在中心路由全网」）",
  );
  // ③ 图与列表必须同源（同一份语义数据）。
  assert.ok(
    page.includes("buildTopologyPeers(") && page.includes("buildTopologyList("),
    "图与列表必须共用语义层的同一份输入",
  );
  // ④ 页面名与副标题：中文说「我的网络」+「从这台设备观察」；
  //    英文不许再用 "Network map/topology"（那是全网图的意思）。
  const zh = read("i18n/locales/zh-cn.ts");
  const en = read("i18n/locales/en-us.ts");
  assert.ok(zh.includes('"topology.title": "我的网络"'), "中文页面名应是「我的网络」");
  assert.ok(
    zh.includes('"topology.subtitle": "从这台设备观察到的网络关系"'),
    "中文副标题必须说明「从这台设备观察」",
  );
  assert.ok(en.includes('"topology.title": "My Network"'), "英文页面名应是 My Network");
  assert.ok(
    !en.includes('"topology.title": "Network map"') &&
      !en.includes('"topology.title": "Network Topology"'),
    "英文页面名不许再叫 Network map/topology（那是全网图）",
  );
  // ⑤ 「中间节点当前不可见」必须说给用户听（relay / mesh 两处提示都在）。
  assert.ok(
    page.includes("needsIntermediateNotice("),
    "relay / mesh 必须显式提示「中间节点当前不可见」",
  );
  assert.ok(
    zh.includes('"topology.relayHint"') && zh.includes('"topology.meshHint"'),
    "中英文提示键都要在（公网中转与 Mesh 各一条）",
  );
});

test("输入框聚焦只用边框变色：不许加外圈/光晕（同一套标准）", () => {
  const css = readFileSync(join(import.meta.dirname, "..", "..", "src", "style.css"), "utf8");
  const rule = /\.gosslan-composer:focus-within\s*\{([^}]*)\}/.exec(css);
  assert.ok(rule, "找不到输入框的聚焦规则（改名就重钉这条）");
  const body = rule[1];
  assert.match(body, /border-color:\s*var\(--gosslan-primary\)/, "聚焦时必须改边框颜色");
  assert.ok(
    !/box-shadow/.test(body),
    "聚焦不许加外圈/光晕（用户 2026-11-16：太亮太夸张）—— 只改边框颜色，全应用一套标准",
  );
  // 空输入框点一下的那条选区带要抹掉
  assert.match(css, /\.gosslan-composer-editor:empty::selection/, "空输入框的选区带没抹掉");
});

/**
 * setup 期同步求值的顺序（2026-11-21 真缺陷）：
 * `usePathPresence` 内部是 `watch(..., { immediate: true })`，它在 setup 阶段**同步**
 * 读一次 `paths.value`。所以「传进去的 computed」必须在它的依赖**之后**声明 ——
 * 否则命中 `const` 的暂时性死区，组件一挂载就 `ReferenceError`。
 *
 * 为什么机器钉得住：`vue-tsc` 对闭包里的前向引用是静的（它只查类型，不做 TDZ 分析），
 * 而 `npm test` 不挂载组件 —— 这一类「次序即语义」的错，此前只能靠人打开面板撞一次。
 */
test("群文件面板：localPaths 必须声明在它读的 files 之后（setup 期同步求值）", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "GroupFilesPanel.vue"),
    "utf8",
  );
  const at = (needle: string) => {
    const i = src.indexOf(needle);
    assert.ok(i >= 0, `锚点漂了：找不到 ${needle}`);
    return i;
  };
  const filesAt = at("const files = computed<GroupFileEntry[]>");
  const localAt = at("const localPaths = computed(");
  assert.ok(
    localAt > filesAt,
    "localPaths 声明在 files 之前 ⇒ usePathPresence 的 immediate 求值会撞 TDZ（打开面板即崩）",
  );
  // 传参本身也要钉：只有它是 computed 才会在 setup 期被读。
  assert.match(
    src,
    /const \{ missing \} = usePathPresence\(localPaths\);/,
    "usePathPresence 的入参变了 —— 这条判据的前提（同步读 paths.value）需要重新确认",
  );

  // 反例自证：把 localPaths 挪到 files 之前，上面那条必须判红（否则它守的是「两段都存在」）。
  const swapped = src.replace(
    "const files = computed<GroupFileEntry[]>",
    "const localPaths = computed(\n  files.value\n);\nconst files = computed<GroupFileEntry[]>",
  );
  assert.notEqual(swapped, src, "变异没落进去 ⇒ 锚点写法变了");
  assert.ok(
    swapped.indexOf("const localPaths = computed(") < swapped.indexOf("const files = computed<GroupFileEntry[]>"),
    "把 localPaths 提前之后仍然没有变红 ⇒ 这条判据在空集上恒绿",
  );
});

test("文案只描述功能，不替用户写用途（离线局域网产品，尤其不许引导「粘贴给 AI」）", () => {
  const dict = (p: string) => readFileSync(join(import.meta.dirname, "..", p), "utf8");
  const zh = dict("i18n/locales/zh-cn.ts");
  const en = dict("i18n/locales/en-us.ts");
  // 用户 2026-11-24（任务卡「复制」的 tooltip 写着「可直接粘贴给 AI」）：本产品跑在
  // **离线局域网**里，替用户指定去处既没有那个服务、也不该由我们替他决定做什么。
  // 口径：提示只描述「这个动作做了什么」（复制了什么、生成了什么），不写「拿去干什么」。
  const offenders = [/粘贴给\s*AI/, /发给\s*AI/, /ready to paste into an AI/i, /paste (it )?into (an? )?AI/i];
  for (const re of offenders) {
    assert.ok(!re.test(zh), `中文文案里还有替用户写用途的句子：${re}`);
    assert.ok(!re.test(en), `英文文案里还有替用户写用途的句子：${re}`);
  }
  // 两条具体回归点（这两条当初都写了"粘到哪儿"）。
  assert.ok(!zh.includes("可直接粘贴给 AI"), "todo.copyTaskHint 不许再引导「粘贴给 AI」");
  assert.ok(
    !/"msg\.fileCopied": "[^"]*粘贴/.test(zh),
    "「已复制文件」只陈述事实，不许再教用户粘到聊天框还是资源管理器",
  );
});
