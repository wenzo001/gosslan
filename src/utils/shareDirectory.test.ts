import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";

const ROOT = join(import.meta.dirname, "..", "..");
const read = (p: string) => readFileSync(join(ROOT, p), "utf8");

test("共享目录：默认折叠、可展开收起、整目录下载有并发上限与进度", () => {
  const src = read("src/components/ShareDirectory.vue");

  // 默认空集 = 全部折叠（深层目录第一次打开不会铺满整屏）
  assert.ok(
    src.includes("const expanded = ref<Set<string>>(new Set())"),
    "展开集合不是默认空 ⇒ 目录会默认全展开",
  );
  assert.ok(src.includes("function toggleDir("), "没有展开/收起");
  // 可见行必须按折叠态过滤，否则折叠只是视觉假象
  assert.ok(src.includes("const visibleEntries = computed"), "没有按折叠态过滤可见行");
  assert.ok(src.includes('v-for="e in visibleEntries"'), "列表没改用可见行");
  // 整目录下载：必须有并发上限（否则一次打满对端）与进度
  assert.ok(src.includes("async function downloadDir("), "没有整目录下载");
  assert.ok(src.includes("DIR_CONCURRENCY"), "整目录下载没有并发上限");
  assert.ok(src.includes("share.dirProgress"), "整目录下载没有进度");
  // 批量下载要静默，否则 N 个文件刷 N 条系统消息
  assert.ok(src.includes("downloadSharedFile(owner, f.path, true)"), "批量下载没有静默");
});

test("共享目录：按目录懒加载，深层文件不再被全局截断", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.ok(src.includes("async function loadDir(path: string, append = false)"), "没有按目录加载入口");
  assert.match(src, /api\.requestShareTree\(owner, path, offset\)/, "展开目录没有把相对路径与页偏移发给后端");
  assert.ok(src.includes("loadedChildren.value = { ...loadedChildren.value, [path]: merged }"), "子层结果没有按目录缓存并合并分页");
  assert.ok(src.includes("legacyFullTree.value = tree.entries"), "旧端忽略 path/offset 时没有整树兼容");
  assert.ok(src.includes("loadingDirs.value.has(path)"), "子层加载没有独立 loading");
  assert.ok(src.includes("dirErrors.value = { ...dirErrors.value, [path]:"), "子层失败没有独立错误");
  assert.ok(src.includes('data-share-load-more-root'), "根目录超过一页时没有加载更多入口");
  assert.match(src, /data-share-load-more\s+:data-path="e\.path"/, "子目录超过一页时没有加载更多入口");
  assert.ok(src.includes("nextOffsets.value = { ...nextOffsets.value, [path]: offset + tree.entries.length }"), "下一页 offset 没有按真实页长度前进");
});

test("共享目录：ZIP 直接落到接收目录（不经系统保存对话框），有准备/进度/完成/失败重试闭环", () => {
  const src = read("src/components/ShareDirectory.vue");
  // macOS 26.3+/27 的 AppKit 会让 +[NSSavePanel savePanel] 返回 NULL，rfd/plugin-dialog 会直接
  // 把主线程 panic 掉（用户 dev 真机实测）。归档流程不得再调系统保存对话框。
  assert.doesNotMatch(src, /@tauri-apps\/plugin-dialog/, "归档流程又引入了系统保存对话框（macOS 27 会崩）");
  assert.ok(!src.includes("const { save }"), "归档流程又调用了 dialog save");
  const start = src.indexOf("async function confirmArchive(");
  const body = src.slice(start, src.indexOf("async function downloadDir(", start));
  assert.ok(body.includes("archivePhase.value = \"preparing\""), "确认后没有进入「正在准备压缩包」态");
  assert.ok(body.includes("archiveTransferId.value = committed.transferId"), "提交后没有接上真实传输进度");
  assert.ok(src.includes("data-share-archive-progress"), "下载进度没有用户可见出口");
  assert.ok(src.includes('role="progressbar"'), "进度条缺少可访问语义");
  assert.ok(src.includes("share.archivePreparing"), "准备压缩包阶段没有文案");
  assert.ok(src.includes("share.archiveError.timeout"), "长时间未收到响应没有超时兜底");
  assert.ok(src.includes("archiveSavedPath.value = savedPath"), "完成态没有展示真实保存路径");
  assert.ok(src.includes("share.archiveSavedTitle"), "完成态没有「下载完成」反馈");
  assert.ok(src.includes("api.openDownloadsDir()"), "完成态没有打开所在文件夹入口");
  assert.ok(src.includes("share.archiveOpenFolder"), "完成态缺少打开文件夹文案");
  assert.ok(src.includes("retryArchive"), "失败态没有重试入口");
  assert.ok(src.includes("resetArchiveResult"), "失败/完成态没有关闭出口");
  const friendWatch = src.slice(src.indexOf("watch(friendId,"), src.indexOf("watch(snapshot,"));
  assert.ok(!friendWatch.includes("archiveTransferId.value = \"\""), "切会话清掉了在途 ZIP");
  assert.ok(!friendWatch.includes("archivePhase.value = null"), "切会话清掉了在途 ZIP 状态");
  assert.ok(src.includes("const archiveInFlight = computed"), "在途 ZIP 没有独占门");
  for (const locale of ["zh-cn", "en-us"]) {
    const dict = read(`src/i18n/locales/${locale}.ts`);
    assert.ok(dict.includes('"share.archiveProgress"'), `${locale} 缺下载进度文案`);
    assert.ok(dict.includes('"share.toast.archiveSaved"'), `${locale} 缺保存成功文案`);
    assert.ok(dict.includes('"share.archivePreparing"'), `${locale} 缺准备中文案`);
    assert.ok(dict.includes('"share.archiveFailTitle"'), `${locale} 缺失败态文案`);
    assert.ok(dict.includes('"share.archiveRetry"'), `${locale} 缺重试文案`);
  }
});

test("群文件面板：可定位到聊天，并给出聊天记录里的时间", () => {
  const panel = read("src/components/GroupFilesPanel.vue");
  const win = read("src/components/ChatWindow.vue");

  assert.ok(panel.includes('(e: "locate", msgId: string)'), "群文件面板没有定位意图");
  // 定位键必须与消息 msg_id 同源：群文件行恒为 `gfile-{transfer_id}`
  assert.ok(panel.includes("gfile-${f.transfer_id}"), "定位键与消息 msg_id 不一致");
  assert.ok(panel.includes("fmtDateTime(f.created_at)"), "时间没有完整时刻（无法核对）");
  assert.ok(panel.includes("fmtConversationTime(f.created_at, t)"), "没有显示聊天里的时间");
  // 父组件必须接住：关面板 + 复用既有定位（含逐页回溯）
  assert.ok(win.includes('@locate="(id) => { filesOpen = false; void locateMessage(id); }"'), "ChatWindow 没接住定位");
});

/**
 * 用户 2026-11-20 实报：对方离线时弹窗卡在「正在读取共享目录…」等超时，最后给一句笼统失败。
 * 共享目录是点对点直连 —— 前置条件（对端在线）不成立时**不该发起读取**。
 */
test("共享目录：对方离线就不发起读取（连 loading 都不许转）", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.ok(src.includes("const peerOnline = computed("), "没有对端在线判定 ⇒ 离线仍会去读");
  assert.match(
    src,
    /enabled: props\.open && !!fid && peerOnline\.value/,
    "query 没被 peerOnline 门住 ⇒ 离线时仍发一次注定失败的 IPC",
  );
  // TanStack 的 disabled query `isPending` 恒为 true：loading 不门住会永远转圈（比超时更糟）
  assert.match(
    src,
    /peerOnline\.value && !!friendId\.value && \(treeQuery\.isPending/,
    "loading 没门住 ⇒ 离线分支上会一直转圈",
  );
  assert.ok(src.includes("if (!peerOnline.value) return;"), "下载路径没有离线兜底");
  // 反例自证：把 enabled 里的门控去掉，同一条正则必须不再命中
  const broken = src.replace(
    "enabled: props.open && !!fid && peerOnline.value",
    "enabled: props.open && !!fid",
  );
  assert.doesNotMatch(broken, /enabled: props\.open && !!fid && peerOnline\.value/, "反例自证：正则在读注释");
});

test("共享归档：complete 先展示数量、大小、排除项，确认后才 commit", () => {
  const src = read("src/components/ShareDirectory.vue");
  const requestStart = src.indexOf("async function requestArchivePlan(");
  const confirmStart = src.indexOf("async function confirmArchive(");
  assert.ok(requestStart >= 0 && confirmStart > requestStart, "缺少计划请求/确认两段流程");
  const requestBody = src.slice(requestStart, confirmStart);
  assert.ok(requestBody.includes("const plan = await api.requestShareArchivePlan(owner, path)"), "计划结果没有进入预览态");
  assert.ok(requestBody.includes("if (snapshot.value?.friendId !== owner) return"), "慢计划响应没有会话归属守卫");
  assert.ok(!requestBody.includes("commitShareArchive"), "请求计划成功就自动 commit，绕过用户确认");

  const confirmBody = src.slice(confirmStart, src.indexOf("async function downloadDir(", confirmStart));
  assert.match(confirmBody, /plan\.status !== "complete"/, "确认入口没有拒绝非 complete 计划");
  assert.ok(confirmBody.includes("api.commitShareArchive(plan.ownerId, plan)"), "确认入口没有提交归档计划");
  assert.ok(src.includes('share.archiveSummary", { count: archivePlan.fileCount, size: formatBytes(archivePlan.totalBytes)'));
  assert.ok(src.includes('share.excludedTitle", { count: archivePlan.excluded.length'));
  assert.ok(src.includes('v-for="item in archivePlan.excluded"'));
  assert.ok(src.includes('@click="confirmArchive"'));
});

test("共享归档：超限/超深展示分批目录，I/O 失败不伪装成可下载批次", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.ok(src.includes('v-else-if="archivePlan.status === \'io_error\'"'), "I/O 失败没有独立错误态");
  assert.ok(src.includes('v-for="batch in archivePlan.batches"'), "超限/超深没有展示分批目录");
  assert.ok(src.includes('@click="downloadBatch(batch)"'), "分批目录/文件没有接回下载动作");
  assert.ok(src.includes("exact && !exact.is_dir"), "平铺文件批次必须走逐文件静默下载");
  assert.ok(src.includes('t(`share.archiveReason.${status}`)'), "分批原因没有走中英词典");
  for (const locale of ["zh-cn", "en-us"]) {
    const dict = read(`src/i18n/locales/${locale}.ts`);
    assert.ok(dict.includes('"share.archiveReason.limit"') && dict.includes('"share.archiveReason.depth"'));
  }
});

test("共享归档：旧对端 UNSUPPORTED 降级为逐文件静默批量下载", () => {
  const src = read("src/components/ShareDirectory.vue");
  // ⚠️ 必须用 rawErrorMessage 判码：detailText() 会把 `code=...` 前缀剥掉，剥完永远认不出 UNSUPPORTED。
  assert.ok(src.includes("rawErrorMessage(err)"), "没有从原始错误串取归档错误码（detailText 会剥掉 code=）");
  assert.ok(src.includes('raw.includes("SHARE_ARCHIVE_UNSUPPORTED")'), "没有识别旧对端不支持归档");
  assert.ok(src.includes("await legacyDownloadDir({ name: path || friendName(), path, is_dir: true, size: 0 })"));
  assert.ok(src.includes("downloadSharedFile(owner, f.path, true)"), "降级路径没有保持静默逐文件下载");
});

test("共享归档：历史按角色读取本地全量，不随当前 friendId 过滤", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.match(src, /api\.listShareDownloads\(\s*historyRole\.value,\s*undefined,/);
  assert.doesNotMatch(src, /historyRole\.value\s*===\s*"owner"\s*\?\s*friendId\.value/, "owner 仍按当前会话过滤");
  assert.doesNotMatch(src, /watch\(\[historyRole,\s*historyStatus,\s*friendId\]/, "切会话会无意义地重拉本地历史");
});

test("共享归档：隐私说明先确认，再继续请求计划", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.ok(src.includes("if (!privacyAcknowledged.value)"), "没有隐私确认门");
  assert.ok(src.includes("pendingArchivePath.value = path"), "隐私确认后丢失了原下载意图");
  assert.ok(src.includes("if (path !== null) void requestArchivePlan(path)"), "隐私确认后没有继续原流程");
  assert.ok(src.includes('share.privacyBody'));
});

test("共享归档：历史删除必须二次确认，加载失败保留旧数据", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.ok(src.includes("function requestRemoveHistory("), "删除按钮没有先进入确认态");
  assert.ok(src.includes("async function confirmRemoveHistory("), "没有独立的删除确认入口");
  const requestStart = src.indexOf("function requestRemoveHistory(");
  const confirmStart = src.indexOf("async function confirmRemoveHistory(");
  assert.ok(!src.slice(requestStart, confirmStart).includes("api.deleteShareDownloadEvent"), "第一次点击就删除了历史");
  assert.ok(src.includes("api.deleteShareDownloadEvent(event.eventId)"));
  assert.ok(src.includes("historyError.value = detailText(err"), "历史读取失败没有错误提示");
  assert.doesNotMatch(src, /history\.value\s*=\s*\[\]/, "失败路径清空了旧历史");
  assert.ok(src.includes('v-if="historyError"'));
  assert.doesNotMatch(src, /v-else-if="error && entries\.length > 0"/, "目录读取失败时旧树被错误分支吞掉");
});

test("共享归档：筛选用 SettingsSelect，模板无原生 select，字面 @ 已转义", () => {
  const src = read("src/components/ShareDirectory.vue");
  assert.ok(src.includes("<SettingsSelect"), "历史状态筛选没有使用统一自绘选择器");
  assert.doesNotMatch(src, /<select\b/i, "模板里仍有原生 select");
  for (const locale of ["zh-cn", "en-us"]) {
    const dict = read(`src/i18n/locales/${locale}.ts`);
    assert.match(dict, /"share\.historyPeer": "\{'@'\}/, `${locale} 的字面 @ 未按 vue-i18n 语法转义`);
    assert.ok(dict.includes('"share.allStatuses"'), `${locale} 缺少全部状态选项`);
  }
});
