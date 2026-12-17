import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

/**
 * 群成员面板的两处用户反馈（2026-12-01）：
 * ① 「群列表应该把在线的优先放在上面，不在线的在下面」；
 * ② 「点击添加成员的时候，群列表面板整个样式就有点崩溃了、也滚不了」——
 *    要求改成另一个弹窗，加完立刻关，然后在列表上就地更新。
 *
 * 这一份是**源码形状**守卫；"真的排在前面 / 弹窗真的在视口内"由运行时探针
 * （`check-ui-runtime.mjs` 的 groupadmin 段）兜底。
 */

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");
const panelSrc = read("../components/GroupMemberPanel.vue");

test("成员行按在线优先排序（稳定排序，同档不重排）", () => {
  assert.match(
    panelSrc,
    /rows\.sort\(\(a, b\) => Number\(b\.online\) - Number\(a\.online\)\)/,
    "memberRows 必须按 online 降序排",
  );
  // 排在机器人 push 之后、return 之前：机器人恒 online，排序要包含它们。
  const pushBots = panelSrc.indexOf("for (const b of groupBots.value)");
  const sortAt = panelSrc.indexOf("rows.sort((a, b) => Number(b.online) - Number(a.online))");
  const ret = panelSrc.indexOf("return rows;", sortAt);
  assert.ok(pushBots > 0 && sortAt > pushBots && ret > sortAt, "排序必须发生在机器人并入之后、返回之前");
});

test("添加成员是独立弹窗，不再在 footer 里原地展开候选列", () => {
  // 独立弹窗的载体：一份带 data-add-member-list 的 BaseModal 模板。
  assert.match(panelSrc, /data-add-member-list/, "必须有一个独立的候选列表容器");
  assert.match(
    panelSrc,
    /<BaseModal[\s\S]{0,200}:open="showAdd && !!group"[\s\S]{0,400}data-add-member-list/,
    "候选列表必须挂在独立的 BaseModal 里（不是 footer 的 div）",
  );
  // 反例：旧的 inline 分支（v-if="!showAdd" … v-else 展开列）不许回来。
  assert.ok(
    !/v-if="!showAdd"/.test(panelSrc),
    "footer 里不许再有「收起/展开候选列」的 v-if=!showAdd 分支",
  );
});

test("加完立刻关弹窗（成功后才关，失败保持打开可重试）", () => {
  const body = panelSrc.slice(panelSrc.indexOf("async function addMember"));
  const fn = body.slice(0, body.indexOf("\n}"));
  const awaitAdd = fn.indexOf("await chat.addGroupMember");
  const closeAt = fn.indexOf("showAdd.value = false");
  const catchAt = fn.indexOf("catch (e)");
  assert.ok(awaitAdd > 0, "addMember 必须先真的调一次 addGroupMember");
  assert.ok(closeAt > awaitAdd && closeAt < catchAt, "关弹窗要在添加成功之后、catch 之前");
});

test("面板开/关两个方向都复位添加弹窗", () => {
  // 第一次出现 `showAdd.value = false` 就是面板 open 的 watcher（模板里的点击在它后面）。
  const at = panelSrc.indexOf("showAdd.value = false");
  assert.ok(at > 0, "没有任何一处复位 showAdd，判据锚点已漂");
  const around = panelSrc.slice(Math.max(0, at - 400), at + 80);
  assert.match(around, /\(\) => props\.open/, "复位必须挂在 `() => props.open` 的 watcher 上");
  assert.match(around, /watch\(/, "复位必须发生在 watch 回调里（不是模块顶层一次性执行）");
});

test("面板关闭时公告/确认弹窗一并复位（不能变成孤儿弹窗挂到别的会话/群）", () => {
  const at = panelSrc.indexOf("() => props.open");
  const end = panelSrc.indexOf("void chat.refreshGroups()", at);
  const openWatch = panelSrc.slice(at, end);
  assert.ok(at > 0 && end > at, "open watcher 锚点已漂");
  for (const [name, reset] of [
    ["公告编辑", "announceEditOpen.value = false"],
    ["公告清除确认", "announceClearOpen.value = false"],
    ["破坏性操作确认", "pendingConfirm.value = null"],
  ] as const) {
    assert.ok(openWatch.includes(reset), `${name}弹窗必须在面板 open 变化时复位`);
  }
  // 反例自证：把复位又包回只处理打开方向的 if (v) 里，下面的形状判据必须判红。
  const wrapped = openWatch.replace(
    /announceEditOpen\.value = false;\s*announceClearOpen\.value = false;/,
    "if (v) {\n      announceEditOpen.value = false;\n      announceClearOpen.value = false;\n    }",
  );
  assert.notEqual(wrapped, openWatch, "反例自证：开放方向复位锚点已漂");
  assert.ok(!wrapped.includes("announceEditOpen.value = false;\n    announceClearOpen.value = false;"));
});

test("添加成员弹窗搜索：关闭清词，已有搜索词时不能因候选变少而隐藏输入框", () => {
  assert.match(
    panelSrc,
    /watch\(showAdd,\s*\(visible\) => \{\s*if \(!visible\) addFriendQuery\.value = ""/,
    "添加成员弹窗关闭（按钮/Esc/加完自动关）必须清掉搜索词",
  );
  assert.match(
    panelSrc,
    /const showAddSearch = computed\(\(\) => addableFriends\.value\.length > 6 \|\| addFriendQuery\.value\.trim\(\)\.length > 0\)/,
    "候选变少但仍有搜索词时必须保留输入框，否则用户清不掉过滤",
  );
});

/**
 * 群公告修改走独立弹窗（用户 2026-12-17：「点击修改弹窗来去修改，不要在面板上卡出那个输入框弹窗修改」），
 * 并在修改旁提供「清除」入口（二次确认后同步全群）。面板头部只留一行摘要，
 * 不再把编辑区常驻塞进头部（矮窗下把高度让给成员列表）。
 */
test("公告编辑走独立弹窗，头部只有摘要 + 修改/清除入口", () => {
  assert.match(panelSrc, /const announceEditOpen = ref\(false\)/, "公告编辑弹窗必须默认关闭");
  assert.match(panelSrc, /data-announce-toggle/, "头部要有「修改 / 发布」入口");
  assert.match(
    panelSrc,
    /<BaseModal[\s\S]{0,160}:open="announceEditOpen"[\s\S]{0,1200}data-announce-input/,
    "公告 textarea 必须在独立 BaseModal 里（不是面板头部原地展开）",
  );
  // 面板头部（data-group-header 块）不许再出现公告输入框/CharCounter 编辑区
  const headerStart = panelSrc.indexOf("data-group-header");
  const headerEnd = panelSrc.indexOf("</template>", headerStart);
  const headerBlock = panelSrc.slice(headerStart, headerEnd);
  assert.ok(headerBlock.length > 0, "找不到群面板头部切块");
  assert.equal(
    headerBlock.includes("data-announce-input"),
    false,
    "面板头部又原地展开了公告输入框",
  );
  // 修改旁必须有「清除」按钮（仅在有公告时出现）与确认弹窗
  assert.match(panelSrc, /data-announce-clear/, "修改旁必须提供清除入口");
  assert.match(panelSrc, /t\("common\.clear"\)/, "清除按钮文案必须走词典");
  assert.match(panelSrc, /chat\.deleteAnnouncement\(/, "清除必须走既有删除公告路径");
  assert.match(panelSrc, /announceClearOpen/, "清除必须有二次确认（不可恢复的全群操作）");
  // 重新打开面板必须复位公告弹窗
  const openWatch = panelSrc.slice(panelSrc.indexOf("() => props.open"), panelSrc.indexOf("void chat.refreshGroups()"));
  assert.match(openWatch, /announceEditOpen\.value = false/, "重新打开面板时必须关闭公告编辑弹窗");
  // 反例自证：把弹窗打开状态默认改成开，判据必须红
  const mutated = panelSrc.replace("const announceEditOpen = ref(false)", "const announceEditOpen = ref(true)");
  assert.notEqual(mutated, panelSrc, "反例自证：锚点已漂");
  assert.ok(!/const announceEditOpen = ref\(false\)/.test(mutated), "改回默认打开后判据竟然还绿 ⇒ 在空转");
  // 公告被外部清除后，确认弹窗的 flag 也必须归零；否则下一条新公告出现时它自动弹出来。
  assert.match(
    panelSrc,
    /watch\(currentAnnouncement, \(ann\) => \{\s*if \(!ann\) announceClearOpen\.value = false;/,
    "旧公告消失时必须关闭它的清除确认",
  );
});

test("破坏性操作统一走 ConfirmDialog，且移除机器人有独立标题", () => {
  assert.match(panelSrc, /<ConfirmDialog[\s\S]{0,400}:open="!!pendingConfirm"/, "破坏性确认必须走统一 ConfirmDialog");
  assert.match(panelSrc, /group\.confirmRemoveBot\.title/, "移除机器人必须有自己的确认标题（不能落到退出群聊）");
  assert.match(panelSrc, /group\.confirmRemoveBot\.body/, "移除机器人必须有独立正文");
});

test("矮窗紧凑档：按视口高度切，且在 resize 上同步、卸载时解绑", () => {
  assert.match(panelSrc, /const DENSE_MAX_HEIGHT = \d+/, "紧凑档必须有明确阈值（不许散落魔法数）");
  assert.match(panelSrc, /denseHeight\.value = window\.innerHeight <= DENSE_MAX_HEIGHT/, "阈值要按 innerHeight 判");
  assert.match(panelSrc, /addEventListener\("resize", syncDenseHeight\)/, "必须监听 resize（拖动窗口要实时切换）");
  assert.match(panelSrc, /removeEventListener\("resize", syncDenseHeight\)/, "卸载必须解绑（否则组件反复挂载会叠监听）");
  assert.match(panelSrc, /data-member-list/, "成员列表容器要有钩子（探针量它还剩多少高度）");
});
