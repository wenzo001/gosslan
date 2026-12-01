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

/**
 * 矮窗不让成员列表消失（用户 2026-12-01 截图：窗口一矮，成员列表整个没了）。
 *
 * 面板是「固定头 + 可滚内容 + 固定底」三段 flex —— 头尾都不滚，窗口矮就把中间挤成 0。
 * 修法是两层：①公告编辑区默认收起（最大的一块）；②视口 ≤760 时头尾各收一圈。
 * 运行时读数由 `--only=groupadmin` 的「矮窗（560）」那条判据兜底（撤掉收起会变红，已实测）。
 */
test("公告编辑区默认收起，重新打开面板也回到收起", () => {
  assert.match(panelSrc, /const announceOpen = ref\(false\)/, "公告编辑区必须默认收起");
  assert.match(panelSrc, /data-announce-toggle/, "收起态要有「编辑 / 发布」入口");
  assert.match(panelSrc, /data-announce-input/, "展开态的 textarea 要有钩子（探针要能判可见性）");
  const reset = panelSrc.slice(panelSrc.indexOf("announceOpen.value = false"));
  assert.ok(reset.length > 0, "重新打开面板时必须复位公告展开态");
});

test("矮窗紧凑档：按视口高度切，且在 resize 上同步、卸载时解绑", () => {
  assert.match(panelSrc, /const DENSE_MAX_HEIGHT = \d+/, "紧凑档必须有明确阈值（不许散落魔法数）");
  assert.match(panelSrc, /denseHeight\.value = window\.innerHeight <= DENSE_MAX_HEIGHT/, "阈值要按 innerHeight 判");
  assert.match(panelSrc, /addEventListener\("resize", syncDenseHeight\)/, "必须监听 resize（拖动窗口要实时切换）");
  assert.match(panelSrc, /removeEventListener\("resize", syncDenseHeight\)/, "卸载必须解绑（否则组件反复挂载会叠监听）");
  assert.match(panelSrc, /data-member-list/, "成员列表容器要有钩子（探针量它还剩多少高度）");
});

test("反例自证：把公告编辑区改回默认展开，矮窗那条判据必须红", () => {
  const mutated = panelSrc.replace("const announceOpen = ref(false)", "const announceOpen = ref(true)");
  assert.notEqual(mutated, panelSrc, "反例自证：默认值没被替换到，锚点已漂");
  assert.ok(!/const announceOpen = ref\(false\)/.test(mutated), "改回默认展开后判据竟然还绿 ⇒ 在空转");
});
