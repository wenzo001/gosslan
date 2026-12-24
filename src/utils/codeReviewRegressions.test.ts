import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const read = (rel: string) => readFileSync(join(ROOT, rel), "utf8");

test("FriendProfile：切换好友时旧安全码/链路响应不得覆盖新好友", () => {
  const src = read("src/components/FriendProfile.vue");
  const start = src.indexOf("let safetyRequestId = 0;");
  assert.ok(start >= 0, "缺安全码请求序号");
  const safety = src.slice(start, src.indexOf("/** 中继跳数", start));
  assert.match(safety, /const requestId = \+\+safetyRequestId;/);
  assert.match(safety, /requestId !== safetyRequestId \|\| props\.friend\.device_id !== id/);
  assert.match(src, /let convLinkRequestId = 0;/);
  assert.match(src, /requestId !== convLinkRequestId \|\| props\.friend\.device_id !== id/);
  // 反例自证：去掉保护后，正向判据必须真的报红，而不是只删字符串再查字符串。
  const safetyGuard = /if \(requestId !== safetyRequestId \|\| props\.friend\.device_id !== id\) return;/;
  const gutted = src.replaceAll(
    "if (requestId !== safetyRequestId || props.friend.device_id !== id) return;",
    "",
  );
  assert.throws(() => assert.match(gutted, safetyGuard), "去掉安全码竞态保护后判据必须失败");
});

test("FriendProfile：设备 IP 地址与设备 ID 支持选中复制（全局禁选下显式开回）", () => {
  const src = read("src/components/FriendProfile.vue");
  assert.match(
    src,
    /<span class="truncate font-mono text-meta gosslan-selectable cursor-text" :title="addressLine">\{\{ addressLine \}\}<\/span>/,
    "IP 地址值必须可选中复制",
  );
  assert.match(
    src,
    /<span class="break-all text-right font-mono text-meta gosslan-selectable cursor-text">\{\{ friend\.device_id \}\}<\/span>/,
    "设备 ID 值必须可选中复制",
  );
  // 反例自证：把 IP 值的 selectable 类摘掉必须让同一条判据失败。
  const broken = src.replace("truncate font-mono text-meta gosslan-selectable cursor-text", "truncate font-mono text-meta");
  assert.notEqual(broken, src, "反例锚点没命中：IP 值 class 变了");
  assert.doesNotMatch(broken, /<span class="truncate font-mono text-meta gosslan-selectable cursor-text" :title="addressLine">/);
});

test("FriendProfile：昵称行分隔线按行归属渲染，自己/非好友不得叠成 2px 双线", () => {
  const src = read("src/components/FriendProfile.vue");
  const divider = '<div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>';
  const countDividers = (block: string) => block.split(divider).length - 1;
  const check = (source: string) => {
    const start = source.indexOf('{{ t("friend.profile.nickname") }}');
    const end = source.indexOf('{{ t("friend.profile.deviceType") }}');
    assert.ok(start > 0 && end > start, "昵称/设备类型锚点缺失");
    const block = source.slice(start, end);
    const safetyOpen = block.indexOf('<template v-if="isFriend && !isSelf">');
    const safetyClose = block.indexOf("\n            </template>", safetyOpen);
    assert.ok(safetyOpen > 0 && safetyClose > safetyOpen, "安全码条件区块锚点缺失");
    assert.equal(countDividers(block), 2, "昵称到设备类型之间应恰好两条分隔线（昵称后 1 + 安全码后 1）");
    const first = block.indexOf(divider);
    const second = block.indexOf(divider, first + divider.length);
    assert.ok(first < safetyOpen, "昵称后的分隔线必须无条件渲染（任何身份都要有）");
    assert.ok(second > safetyOpen && second < safetyClose, "安全码行的分隔线必须留在安全码条件内");
    assert.ok(
      !block.slice(safetyClose).includes(divider),
      "安全码条件之后又出现分隔线 ⇒ 自己/非好友资料页昵称下会叠成 2px",
    );
  };
  check(src);
  // 反例自证：把安全码行的分隔线挪回 template 外（原先的 bug）必须被判据抓住。
  const buggy = src.replace(
    '            <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>\n            </template>',
    '            </template>\n            <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>',
  );
  assert.notEqual(buggy, src, "反例锚点没命中：安全码行分隔线位置变了");
  assert.throws(() => check(buggy), "分隔线挪出条件外必须失败");
});

test("TodoImageThumb：卸载后在途加载不得再排重试或继续拉对端", () => {
  const src = read("src/components/TodoImageThumb.vue");
  assert.match(src, /let disposed = false;/);
  assert.match(src, /function scheduleRetry\(cid: string, name: string, gen: number\)/);
  assert.match(src, /if \(disposed \|\| gen !== generation\) return false;/);
  assert.match(src, /if \(disposed \|\| gen !== generation\) return;/);
  const unmountGuard = /onBeforeUnmount\(\(\) => \{[\s\S]*?disposed = true;[\s\S]*?generation \+= 1;[\s\S]*?cancelRetry\(\);/;
  assert.match(src, unmountGuard);
  const gutted = src.replace("disposed = true;", "");
  assert.throws(() => assert.match(gutted, unmountGuard), "卸载时不置 disposed 的回归必须被门禁抓住");
});

test("MyTasks：移动端全屏时滚动区必须撑满而不是被 60vh 截断", () => {
  const src = read("src/components/MyTasks.vue");
  assert.match(src, /:fullscreen="app\.isMobile"/);
  assert.match(src, /:class="app\.isMobile \? 'min-h-0 flex-1' : 'max-h-\[60vh\]'"/);
  assert.doesNotMatch(src, /class="gosslan-scroll max-h-\[60vh\]"/);
});

test("FavoritePanel：搜索框接统一 SearchField（清除后回焦由 SearchField 保证）", () => {
  // 2026-12-17：收藏的左栏搜索收编到共享 SearchField —— 锚点从内联 input/clearKeyword 搬到「列表接线 + 组件清除回焦」。
  const src = read("src/components/FavoritePanel.vue");
  const field = read("src/components/ui/SearchField.vue");
  assert.match(src, /<SearchField[\s\S]{0,400}v-model="keyword"/);
  assert.match(src, /:placeholder="t\('favorite\.searchPlaceholder'\)"/);
  assert.doesNotMatch(src, /@click="keyword = ''"/, "又退回内联清空按钮了");
  assert.match(field, /v-if="props\.showClear && props\.modelValue"[\s\S]{0,400}@click="clear"/);
  assert.match(field, /function clear\(\) \{[^{}]*inputRef\.value\?\.focus\(\);/);
  const gutted = src.replace("<SearchField", "<input");
  assert.notEqual(gutted, src);
  assert.throws(() => assert.match(gutted, /<SearchField[\s\S]{0,400}v-model="keyword"/), "回退到内联 input 必须被抓住");
});

test("ShareDirectory：历史搜索必须防抖后再发起 IPC", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.match(src, /const deferredHistoryQuery = refDebounced\(historyQuery, INPUT_DEFER_MS\);/);
  assert.match(src, /deferredHistoryQuery\.value \|\| undefined/);
  assert.match(src, /watch\(deferredHistoryQuery, \(\) => \{ void loadHistory\(\); \}\);/);
  assert.doesNotMatch(src, /watch\(historyQuery, \(\) => \{ void loadHistory\(\); \}\);/);
});

test("GroupFilesPanel：内层列表不得再吃 BaseModal 的 16px 横向缩进，行内容与标题同基线", () => {
  const src = read("src/components/GroupFilesPanel.vue");
  const css = read("src/style.css");
  const check = (source: string, style: string) => {
    const issues: string[] = [];
    const scroll = source.match(
      /<OverlayScroll[^>]*class="([^"]*\bgosslan-scroll\b[^"]*)"/g)?.find((m) => m.includes("max-h-80")) ?? "";
    if (!scroll) issues.push("找不到群文件列表的局部滚动容器");
    if (!scroll.includes("gosslan-scroll--flush")) {
      issues.push("内层列表缺 gosslan-scroll--flush（会叠加第二份 16px 缩进，与标题错位）");
    }
    if (!scroll.includes("gosslan-scroll--bleed-x")) {
      issues.push("内层列表缺 gosslan-scroll--bleed-x（-mx 被 width:100% 抵消，右侧会内缩 10px）");
    }
    if (!scroll.includes("-mx-2.5")) {
      issues.push("内层列表缺 -mx-2.5（行 hover 底色无法在 16px 基线外保留呼吸边）");
    }
    if (
      !/\.gosslan-os\.n-scrollbar\.gosslan-scroll--bleed-x\s*\{[^}]*width:\s*calc\(100% \+ 1\.25rem\)\s*;/.test(style)
    ) {
      issues.push("style.css 缺 bleed-x 宽度补偿（OverlayScroll 根 width:100% 会让左右外扩不对称）");
    }
    const row = source.match(
      /v-for="f in files"[\s\S]{0,300}?class="([^"]*)"/,
    )?.[1] ?? "";
    if (!/\bpl-2\.5\b/.test(row)) issues.push("文件行必须 pl-2.5，图标左缘才落在 16px 基线");
    if (!/\bpr-1\b/.test(row)) {
      issues.push("文件行必须 pr-1：尾部 28px 按钮内的 16px 图标再内缩 6px，右缘墨迹才对得齐 16px 基线");
    }
    if (/\bpx-2\.5\b/.test(row)) issues.push("文件行又回到左右同值 px-2.5（右侧图标墨迹会比左侧多缩 6px）");
    if (!/\.gosslan-scroll--flush\s*\{[^}]*padding-inline:\s*0\s*;/.test(style)) {
      issues.push("style.css 缺 .gosslan-scroll--flush 的 padding-inline: 0 覆盖");
    }
    if (
      !/\.gosslan-os\.gosslan-scroll--flush\s+\.n-scrollbar-content\s*\{[^}]*padding-inline:\s*0\s*;/.test(style)
    ) {
      issues.push("style.css 缺 content 盒的 flush 兜底（未挂载路径仍会多缩进 16px）");
    }
    return issues;
  };
  assert.deepEqual(check(src, css), [], check(src, css).join("\n"));

  // 反例自证 ①：把 flush 类摘掉（恢复叠双份 16px 缩进）必须被抓住。
  const doubleInset = src.replace("gosslan-scroll gosslan-scroll--flush gosslan-scroll--bleed-x -mx-2.5", "gosslan-scroll gosslan-scroll--bleed-x -mx-2.5");
  assert.notEqual(doubleInset, src, "反例锚点没命中：列表滚动容器 class 变了");
  assert.ok(check(doubleInset, css).length > 0, "内层再次叠加缩进必须失败");
  // 反例自证 ①b：去掉 bleed-x（只留 -mx，右侧会内缩 10px）必须被抓住。
  const lopsided = src.replace(" gosslan-scroll--bleed-x -mx-2.5", " -mx-2.5");
  assert.notEqual(lopsided, src, "反例锚点没命中：列表滚动容器 bleed-x 变了");
  assert.ok(check(lopsided, css).length > 0, "左右外扩不对称必须失败");
  // 反例自证 ②：CSS 里的 flush 覆盖被删掉也必须失败（否则类名在、缩进仍在）。
  const noFlushCss = css.replace(".gosslan-scroll--flush {\n  padding-inline: 0;\n}", ".gosslan-scroll--flush {\n}");
  assert.notEqual(noFlushCss, css, "反例锚点没命中：flush CSS 块变了");
  assert.ok(check(src, noFlushCss).length > 0, "flush 覆盖失效必须失败");
  // 反例自证 ③：右内距回到 px-2.5，右缘墨迹会比左缘多缩 6px，必须失败。
  const symmetricPad = src.replace("py-2 pl-2.5 pr-1 transition", "px-2.5 py-2 transition");
  assert.notEqual(symmetricPad, src, "反例锚点没命中：文件行内距 class 变了");
  assert.ok(check(symmetricPad, css).length > 0, "左右同值内距（忽略图标内缩）必须失败");
});

test("文件名全链路保留：粘贴图/转发/重发/收藏发送都显式携带原名，不拿托管副本路径当名字", () => {
  const api = read("src/api/index.ts");
  const media = read("src/stores/chat/media.ts");
  const chatWindow = read("src/components/ChatWindow.vue");
  const messageItem = read("src/components/MessageItem.vue");
  const favorite = read("src/components/FavoritePanel.vue");
  const check = (overrides: { chatWindow?: string; favorite?: string } = {}) => {
    const win = overrides.chatWindow ?? chatWindow;
    const fav = overrides.favorite ?? favorite;
    const issues: string[] = [];
    if (!/sendFileAuto:[\s\S]{0,700}displayName: displayName \?\? null/.test(api)) {
      issues.push("api.sendFileAuto 没把 displayName 传给后端");
    }
    if (!/sendGroupFile:[\s\S]{0,500}displayName: displayName \?\? null/.test(api)) {
      issues.push("api.sendGroupFile 没把 displayName 传给后端");
    }
    if (!/saveOutgoingImage:[\s\S]{0,300}name: name \?\? null/.test(api)) {
      issues.push("api.saveOutgoingImage 没把原名传给后端");
    }
    if (!media.includes("api.sendFileAuto(convId, path, msgId, localId, displayName?.trim() || undefined)")) {
      issues.push("sendFileTo 没把 displayName 传给 sendFileAuto");
    }
    if (!media.includes("api.sendGroupFile(groupId, path, msgId, displayName?.trim() || undefined)")) {
      issues.push("sendGroupFileTo 没把 displayName 传给 sendGroupFile");
    }
    if (!media.includes("const { path, name } = await api.saveOutgoingImage(dataUrl, displayName);")
      || !media.includes("sendFileTo(convId, path, undefined, \"image\", name)")
      || !media.includes("api.sendGroupFile(convId.slice(6), path, undefined, name)")) {
      issues.push("粘贴图片的显示名没有从 saveOutgoingImage 流到单聊/群发送入口");
    }
    if (!win.includes("chat.sendImage(convId, dataUrl, file.name || undefined)")) {
      issues.push("粘贴图片没把原文件名传给 sendImage");
    }
    if (!win.includes("const displayName = parseFileMeta(f.content)?.name;")) {
      issues.push("单条转发没从原消息 content.name 取显示名");
    }
    if (!win.includes("const displayName = parseFileMeta(m.content)?.name;")) {
      issues.push("批量逐条转发没从原消息 content.name 取显示名");
    }
    if (!messageItem.includes("const displayName = fileMeta.value?.name;")
      || !messageItem.includes("chat.sendGroupFileTo(msg.conv_id.replace(/^group:/, \"\"), path, undefined, displayName)")
      || !messageItem.includes("chat.sendFileTo(msg.conv_id, path, undefined, undefined, displayName)")) {
      issues.push("重发失败文件没沿用原消息的 fileMeta.name");
    }
    if (!fav.includes("const displayName = parseFileMeta(f.content)?.name;")
      || fav.includes("const displayName = metaOf(f)?.name;")
      || !fav.includes("chat.sendGroupFileTo(convId.slice(6), f.media_path, undefined, displayName)")
      || !fav.includes("chat.sendFileTo(convId, f.media_path, undefined, undefined, displayName)")) {
      issues.push("从收藏转发必须传收藏载荷里 content.name 的真实原名；metaOf 的「文件/File」兜底不得当线上文件名");
    }
    return issues;
  };
  assert.deepEqual(check(), [], check().join("\n"));
  // 反例自证：摘掉转发的显示名传递，必须被抓住。
  const gutted = chatWindow.replace("const displayName = parseFileMeta(f.content)?.name;", "const displayName = undefined;");
  assert.notEqual(gutted, chatWindow, "反例锚点没命中：单条转发的显示名行变了");
  assert.ok(check({ chatWindow: gutted }).length > 0, "摘掉转发显示名后判据仍绿 ⇒ 空转");
  // 反例自证②：收藏转发退回 `metaOf(f)?.name`（缺名时是本地化「文件/File」）必须被抓住。
  const guttedFav = favorite.replace("const displayName = parseFileMeta(f.content)?.name;", "const displayName = metaOf(f)?.name;");
  assert.notEqual(guttedFav, favorite, "反例锚点没命中：收藏转发的显示名行变了");
  assert.ok(check({ favorite: guttedFav }).length > 0, "收藏名退回 metaOf 兜底后判据仍绿 ⇒ 空转");
});

test("CSP：HEIC 转换与 data URL 图片复制不得调用 fetch(data:...)", () => {
  const composer = read("src/components/chat/MessageComposer.vue");
  const copyImage = read("src/utils/copyImage.ts");
  assert.match(composer, /const blob = dataUrlToBlob\(jpegDataUrl\);/);
  assert.doesNotMatch(composer, /fetch\(jpegDataUrl\)/);
  assert.match(copyImage, /let blob = dataUrlToBlob\(url\);/);
});
