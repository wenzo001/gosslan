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

test("CSP：HEIC 转换与 data URL 图片复制不得调用 fetch(data:...)", () => {
  const composer = read("src/components/chat/MessageComposer.vue");
  const copyImage = read("src/utils/copyImage.ts");
  assert.match(composer, /const blob = dataUrlToBlob\(jpegDataUrl\);/);
  assert.doesNotMatch(composer, /fetch\(jpegDataUrl\)/);
  assert.match(copyImage, /let blob = dataUrlToBlob\(url\);/);
});
